//! The rules that sort mail (#238) for AI agents using the local MCP server.
//! The app decides which rules an agent may change and calls these. Each
//! change applies only while the rules are as the agent saw them, and gives
//! what its activity log entry keeps for undo.

use crate::Core;
use crate::agents::labelled;
use crate::db::repo::{self, agent_activity::LabelChange};
use crate::error::Result;
use crate::models::{MailRule, MessageCursor, RuleAction, now_ms};
use crate::rules;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

/// What an agent did to the rules, kept for undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RuleChange {
    Created {
        rule: MailRule,
    },
    Changed {
        before: MailRule,
        after: MailRule,
    },
    Deleted {
        rule: MailRule,
        /// Every rule in order before it went, to put it back in its place.
        order: Vec<i64>,
    },
    Reordered {
        before: Vec<i64>,
        after: Vec<i64>,
    },
}

/// Whose mail the rules of a change sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sorted {
    Account(i64),
    Every,
}

impl Sorted {
    fn by(rule: &MailRule) -> Self {
        rule.account_id.map_or(Self::Every, Self::Account)
    }

    /// As `Core::rules_changed` takes it.
    pub(crate) fn account(self) -> Option<i64> {
        match self {
            Self::Account(account_id) => Some(account_id),
            Self::Every => None,
        }
    }
}

/// The Inbox mail a rule matches that an agent may read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRuleMatches {
    /// Where each match stands, newest first.
    pub messages: Vec<MessageCursor>,
    /// Messages the rule cannot tell about yet, as
    /// [`rules::InboxMatches::unknown`].
    pub unknown: usize,
}

/// What a run of a rule did, for undo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRuleRun {
    pub action_ids: Vec<i64>,
    pub label_changes: Vec<LabelChange>,
}

impl Core {
    /// Saves `rule` for an agent: a new one, or with `before` a change of
    /// that rule. None, and nothing saved, when the rule is not as `before`
    /// any more.
    pub async fn save_agent_rule(
        &self,
        rule: MailRule,
        before: Option<MailRule>,
    ) -> Result<Option<(MailRule, RuleChange)>> {
        let saved = self
            .db
            .write(move |conn| {
                let tx = conn.transaction()?;
                if let Some(before) = &before {
                    if repo::rules::get(&tx, before.id)?.as_ref() != Some(before) {
                        return Ok(None);
                    }
                    // As in Settings, a rule whose folder is gone can still
                    // be turned off.
                    if !only_switched(before, &rule) {
                        rules::check_saved(&tx, &rule)?;
                    } else if rule.enabled {
                        rules::check_twin(&tx, &rule)?;
                    }
                } else {
                    rules::check_saved(&tx, &rule)?;
                }
                let saved = repo::rules::save(&tx, &rule, now_ms())?;
                tx.commit()?;
                let change = match before {
                    Some(before) => RuleChange::Changed {
                        before,
                        after: saved.clone(),
                    },
                    None => RuleChange::Created {
                        rule: saved.clone(),
                    },
                };
                Ok(Some((saved, change)))
            })
            .await?;
        if let Some((_, change)) = &saved {
            self.rules_changed(change.sorted().account());
        }
        Ok(saved)
    }

    /// Deletes `rule` for an agent. None, and nothing deleted, when the rule
    /// is not like that any more.
    pub async fn delete_agent_rule(&self, rule: MailRule) -> Result<Option<RuleChange>> {
        let change = self
            .db
            .write(move |conn| {
                let tx = conn.transaction()?;
                if repo::rules::get(&tx, rule.id)?.as_ref() != Some(&rule) {
                    return Ok(None);
                }
                let order = order(&tx)?;
                repo::rules::delete(&tx, rule.id)?;
                tx.commit()?;
                Ok(Some(RuleChange::Deleted { rule, order }))
            })
            .await?;
        if let Some(change) = &change {
            self.rules_changed(change.sorted().account());
        }
        Ok(change)
    }

    /// Tries the rules in the order `after` from now on, for an agent. None,
    /// and nothing changed, when their order is not `before` any more.
    pub async fn reorder_agent_rules(
        &self,
        before: Vec<i64>,
        after: Vec<i64>,
    ) -> Result<Option<RuleChange>> {
        let change = self
            .db
            .write(move |conn| {
                let tx = conn.transaction()?;
                if order(&tx)? != before {
                    return Ok(None);
                }
                repo::rules::reorder(&tx, &after)?;
                tx.commit()?;
                Ok(Some(RuleChange::Reordered { before, after }))
            })
            .await?;
        if change.is_some() {
            self.rules_changed(None);
        }
        Ok(change)
    }

    /// The Inbox mail `rule` matches now, saved or not, that an agent may
    /// read when it may read the folders `readable`, from the message after
    /// `cursor` on. See [`Self::agent_folder_ids`].
    pub async fn agent_rule_matches(
        &self,
        rule: MailRule,
        readable: Vec<i64>,
        cursor: Option<MessageCursor>,
    ) -> Result<AgentRuleMatches> {
        self.db
            .read(move |conn| {
                rules::check(conn, &rule)?;
                let (messages, unknown) =
                    rules::inbox_matches_within(conn, &rule, Some(&readable), cursor)?;
                Ok(AgentRuleMatches { messages, unknown })
            })
            .await
    }

    /// Runs `rule` on `message_ids`, Inbox mail it matches, for an agent. The
    /// run and what undo needs of it commit together.
    pub async fn run_agent_rule(
        &self,
        rule: MailRule,
        message_ids: Vec<i64>,
    ) -> Result<AgentRuleRun> {
        let (run, ran) = self
            .db
            .write(move |conn| {
                let tx = conn.transaction()?;
                rules::check(&tx, &rule)?;
                let mut label_ids = Vec::new();
                for action in &rule.actions {
                    if let RuleAction::Label { label } = action
                        && !label_ids.contains(label)
                    {
                        label_ids.push(*label);
                    }
                }
                let mut had = Vec::new();
                for &label_id in &label_ids {
                    had.push(labelled(&tx, &message_ids, label_id)?);
                }
                let ran = rules::run_on(&tx, &rule, &message_ids)?;
                // Labels are undone message by message: those of this device
                // change without a queued action, and others queue one even
                // for a message that had the label before.
                let mut run = AgentRuleRun::default();
                for &action_id in &ran.action_ids {
                    if label_ids.is_empty()
                        || repo::actions::get(&tx, action_id)?
                            .is_some_and(|action| action.kind != "add_label")
                    {
                        run.action_ids.push(action_id);
                    }
                }
                for (label_id, had) in label_ids.into_iter().zip(had) {
                    run.label_changes.extend(
                        labelled(&tx, &message_ids, label_id)?
                            .into_iter()
                            .filter(|message_id| !had.contains(message_id))
                            .map(|message_id| LabelChange {
                                message_id,
                                label_id,
                                added: true,
                            }),
                    );
                }
                tx.commit()?;
                Ok((run, ran))
            })
            .await?;
        self.rule_ran(&ran).await;
        Ok(run)
    }

    /// Forgets what agents did to the rules once that is too old to undo.
    pub async fn forget_old_rule_changes(&self) -> Result<()> {
        self.db
            .write(|conn| repo::agent_activity::forget_rule_changes(conn, now_ms()))
            .await
    }
}

impl RuleChange {
    fn sorted(&self) -> Sorted {
        match self {
            Self::Created { rule } | Self::Deleted { rule, .. } => Sorted::by(rule),
            // A rule moved to another account leaves the first one's server.
            Self::Changed { before, after } if before.account_id == after.account_id => {
                Sorted::by(after)
            }
            Self::Changed { .. } | Self::Reordered { .. } => Sorted::Every,
        }
    }
}

/// Whether `after` is `before` turned on or off and nothing more.
pub fn only_switched(before: &MailRule, after: &MailRule) -> bool {
    before
        == &MailRule {
            enabled: before.enabled,
            ..after.clone()
        }
}

/// Every rule's id, in order.
pub(crate) fn order(conn: &Connection) -> Result<Vec<i64>> {
    Ok(repo::rules::list(conn)?
        .into_iter()
        .map(|rule| rule.id)
        .collect())
}

/// The rule ids of `ids` that are in both `current` and `before`, in the
/// order of `ids`.
fn known(ids: &[i64], current: &[i64], before: &[i64]) -> Vec<i64> {
    ids.iter()
        .copied()
        .filter(|id| current.contains(id) && before.contains(id))
        .collect()
}

/// If `change` can be taken back now: the rules are as the agent left them,
/// and a rule that comes back has its account. What the user did since
/// stays.
pub(crate) fn can_take_back(conn: &Connection, change: &RuleChange) -> Result<bool> {
    let unchanged = |rule: &MailRule| {
        Ok::<_, crate::error::CoreError>(repo::rules::get(conn, rule.id)?.as_ref() == Some(rule))
    };
    // A rule cannot come back for an account that is gone.
    let has_account = |rule: &MailRule| match rule.account_id {
        Some(account_id) => Ok(repo::accounts::get(conn, account_id)?.is_some()),
        None => Ok::<_, crate::error::CoreError>(true),
    };
    Ok(match change {
        RuleChange::Created { rule } => unchanged(rule)?,
        RuleChange::Changed { before, after } => unchanged(after)? && has_account(before)?,
        RuleChange::Deleted { rule, .. } => has_account(rule)?,
        RuleChange::Reordered { before, after } => {
            let current = order(conn)?;
            let (old, left) = (
                known(before, &current, before),
                known(after, &current, before),
            );
            known(&current, &current, before) == left && old != left
        }
    })
}

/// Takes `change` back at `now`, and gives whose mail the rules sort. None,
/// and nothing changed, when [`can_take_back`] is false. An error when the
/// rule that comes back would make the same Gmail filter as another synced
/// rule.
pub(crate) fn take_back(
    conn: &Connection,
    change: &RuleChange,
    now: i64,
) -> Result<Option<Sorted>> {
    if !can_take_back(conn, change)? {
        return Ok(None);
    }
    match change {
        RuleChange::Created { rule } => {
            repo::rules::delete(conn, rule.id)?;
        }
        RuleChange::Changed { before, .. } => {
            // Undo can turn a rule on: Gmail keeps one filter of a kind.
            crate::rules::check_twin(conn, before)?;
            repo::rules::save(conn, before, now)?;
        }
        RuleChange::Deleted { rule, order: was } => {
            // It comes back as a new rule: a rule made since can have its id.
            crate::rules::check_twin(
                conn,
                &MailRule {
                    id: 0,
                    ..rule.clone()
                },
            )?;
            let mut now_in_order = order(conn)?;
            let id = repo::rules::restore(conn, rule, now)?;
            now_in_order.insert(place_of(rule.id, was, &now_in_order), id);
            repo::rules::reorder(conn, &now_in_order)?;
        }
        RuleChange::Reordered { before, .. } => {
            let current = order(conn)?;
            // Rules made since keep their places.
            let mut old = known(before, &current, before).into_iter();
            let restored = current
                .iter()
                .map(|id| {
                    if before.contains(id) {
                        old.next().unwrap_or(*id)
                    } else {
                        *id
                    }
                })
                .collect::<Vec<_>>();
            repo::rules::reorder(conn, &restored)?;
        }
    }
    Ok(Some(change.sorted()))
}

/// Where rule `id` goes back into `current`, given the order it `was` in:
/// after the nearest rule that came before it and is still there, else
/// before the nearest one that came after it.
fn place_of(id: i64, was: &[i64], current: &[i64]) -> usize {
    let at = was
        .iter()
        .position(|other| *other == id)
        .unwrap_or(was.len());
    let find = |other: &i64| current.iter().position(|id| id == other);
    was[..at]
        .iter()
        .rev()
        .find_map(find)
        .map(|index| index + 1)
        .or_else(|| was[at..].iter().find_map(find))
        .unwrap_or(current.len())
}

#[cfg(test)]
#[path = "agent_rules_tests.rs"]
mod tests;
