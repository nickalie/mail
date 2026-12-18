//! What Settings → Rules shows of the sync of rules: where each rule of an
//! account that syncs is, and the server items that rules can't express,
//! in plain parts that the page puts in words.

use super::state::{self, ReadOnly, State, SyncProvider};
use super::{gmail, outlook};
use crate::Core;
use crate::db::repo;
use crate::error::Result;
use crate::models::{MailRule, ReadOnlyWhy, RuleHereWhy, ServerRules};
use crate::server_rules::{Backend, backend};
use rusqlite::{Connection, params};
use serde_json::Value;

/// Where a rule of an account that syncs is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPlace {
    /// The server has the rule as it is here.
    Synced,
    /// The server has the rule as it was before a change here, which waits
    /// to go there.
    Changed,
    /// The rule can sync, but the server doesn't have it yet.
    New,
    /// The rule stays on this device, for this reason, and the server has
    /// nothing of it.
    Here(RuleHereWhy),
}

impl SyncPlace {
    /// Whether the server has an item for the rule, which a delete of the
    /// rule also deletes.
    pub fn on_server(self) -> bool {
        matches!(self, Self::Synced | Self::Changed)
    }
}

/// A rule of an account that syncs, and where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncedRule {
    pub rule_id: i64,
    pub place: SyncPlace,
}

/// A part of a server item, as the page tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemPart {
    From,
    To,
    Subject,
    /// Words anywhere in the message.
    Body,
    /// A Gmail search.
    Search,
    /// A Gmail search that mail must not match.
    NotSearch,
    Attachments,
    /// Larger than the value, in KB.
    Larger,
    /// Smaller than the value, in KB.
    Smaller,
    /// A condition that rules don't have, named by the server.
    Condition,
    /// It adds the label named in the value.
    Label,
    /// It removes the label named in the value.
    Unlabel,
    /// It keeps mail out of the Inbox.
    SkipInbox,
    MarkRead,
    Star,
    /// It moves mail to Trash.
    Trash,
    /// It marks mail as important.
    Important,
    /// It never marks mail as important.
    NotImportant,
    /// It never sends mail to Spam.
    NotSpam,
    /// It puts mail in the Gmail category in the value.
    Category,
    /// It sends mail to the addresses in the value.
    Forward,
    /// It moves mail to a folder.
    Move,
    /// It copies mail to a folder.
    Copy,
    DeleteForGood,
    /// It marks mail with the importance in the value.
    Importance,
    /// It gives mail the Outlook categories in the value.
    Categories,
    /// It stops the rules after it.
    Stop,
    /// An action that rules don't have, named by the server.
    Action,
    /// The server has the item turned off.
    Off,
}

impl ItemPart {
    /// The name of the part for the page.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::To => "to",
            Self::Subject => "subject",
            Self::Body => "body",
            Self::Search => "search",
            Self::NotSearch => "not-search",
            Self::Attachments => "attachments",
            Self::Larger => "larger",
            Self::Smaller => "smaller",
            Self::Condition => "condition",
            Self::Label => "label",
            Self::Unlabel => "unlabel",
            Self::SkipInbox => "skip-inbox",
            Self::MarkRead => "mark-read",
            Self::Star => "star",
            Self::Trash => "trash",
            Self::Important => "important",
            Self::NotImportant => "not-important",
            Self::NotSpam => "not-spam",
            Self::Category => "category",
            Self::Forward => "forward",
            Self::Move => "move",
            Self::Copy => "copy",
            Self::DeleteForGood => "delete-for-good",
            Self::Importance => "importance",
            Self::Categories => "categories",
            Self::Stop => "stop",
            Self::Action => "action",
            Self::Off => "off",
        }
    }
}

/// One line of the summary of a server item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemLine {
    pub part: ItemPart,
    pub value: String,
    /// The line tells an exception: mail that meets it is left alone.
    pub except: bool,
}

/// A server item that rules can't express, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlyItem {
    pub server_id: String,
    /// Outlook's name of the item. Empty for a Gmail filter, which has none.
    pub name: String,
    pub why: ReadOnlyWhy,
    /// How many of the account's rules on Outlook run before it. None for
    /// Gmail, which runs every filter.
    pub rules_before: Option<usize>,
    /// What it tests, then what it does.
    pub lines: Vec<ItemLine>,
}

/// An account whose rules sync, as Settings → Rules shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncView {
    pub account_id: i64,
    pub provider: SyncProvider,
    /// A personal Microsoft account, which has its own Outlook on the web.
    pub personal_microsoft: bool,
    /// The account's own rules, in order.
    pub rules: Vec<SyncedRule>,
    /// In the order that Outlook runs them, or in the order of Gmail's list.
    pub read_only: Vec<ReadOnlyItem>,
}

impl Core {
    /// The accounts whose rules sync with Gmail or Outlook, as Settings →
    /// Rules shows them.
    pub async fn rule_sync_view(&self) -> Result<Vec<SyncView>> {
        self.db.read(|conn| views(conn)).await
    }
}

/// The accounts whose rules sync, as the page shows them.
pub(crate) fn views(conn: &Connection) -> Result<Vec<SyncView>> {
    let settings = repo::settings::get(conn)?;
    let rules = repo::rules::list(conn)?;
    let servers = repo::server_rules::all(conn)?;
    let mut views = Vec::new();
    for config in repo::accounts::list_configs(conn)? {
        let provider = match backend(&config) {
            Some(Backend::Gmail) if settings.rules_sync_gmail => SyncProvider::Gmail,
            Some(Backend::Outlook) if settings.rules_sync_outlook => SyncProvider::Outlook,
            _ => continue,
        };
        let state = state::read(conn, config.id, provider, &config.email)?;
        let server = servers.iter().find(|server| server.account_id == config.id);
        let own = rules
            .iter()
            .filter(|rule| rule.account_id == Some(config.id))
            .collect::<Vec<_>>();
        let gmail = match provider {
            SyncProvider::Gmail => Some(gmail::Context::load(conn, config.id)?),
            SyncProvider::Outlook => None,
        };
        let mut items = state
            .as_ref()
            .map(|state| state.read_only.iter().collect::<Vec<_>>())
            .unwrap_or_default();
        items.sort_by_key(|item| (sequence(item), item.place));
        // Where each rule here is on Outlook, with the moves that Outlook
        // does not have yet. Only a rule with a link counts. Thus an item
        // that the app deletes, or a rule that is gone here, has no effect.
        let places = state
            .iter()
            .flat_map(|state| &state.links)
            .filter(|link| own.iter().any(|rule| rule.id == link.rule_id))
            .filter_map(|link| link.moving.or(link.sequence))
            .collect::<Vec<_>>();
        let rules = own
            .into_iter()
            .map(|rule| SyncedRule {
                rule_id: rule.id,
                place: place(rule, provider, state.as_ref(), server, gmail.as_ref()),
            })
            .collect();
        let names = match provider {
            SyncProvider::Gmail => label_names(conn, config.id)?,
            SyncProvider::Outlook => Vec::new(),
        };
        let read_only = items
            .into_iter()
            .map(|item| summary(item, provider, &names, &places))
            .collect();
        views.push(SyncView {
            account_id: config.id,
            provider,
            personal_microsoft: config.personal_microsoft_account(),
            rules,
            read_only,
        });
    }
    Ok(views)
}

/// Where `rule` is, as it syncs with `provider`. The link tells first: the
/// server runs the item of a linked rule, also when it refused a change of
/// it, which the next pass tries again. Without a link, the reason that the
/// last pass gave comes before the render, as Gmail can refuse a filter that
/// the rule renders.
fn place(
    rule: &MailRule,
    provider: SyncProvider,
    state: Option<&State>,
    server: Option<&ServerRules>,
    gmail: Option<&gmail::Context>,
) -> SyncPlace {
    if let Some(link) =
        state.and_then(|state| state.links.iter().find(|link| link.rule_id == rule.id))
    {
        let digest = match provider {
            SyncProvider::Gmail => gmail::digest(rule),
            SyncProvider::Outlook => outlook::digest(rule),
        };
        return if link.rule == digest {
            SyncPlace::Synced
        } else {
            SyncPlace::Changed
        };
    }
    if let Some(here) =
        server.and_then(|server| server.here.iter().find(|here| here.rule_id == rule.id))
    {
        return SyncPlace::Here(here.why);
    }
    // A Gmail rule that can't render stays here. The Outlook render needs
    // the folders that Graph knows, and the next pass tells.
    match gmail.map(|context| gmail::render(rule, context)) {
        Some(Err(why)) => SyncPlace::Here(why),
        _ => SyncPlace::New,
    }
}

/// The names of account `account_id`'s Gmail labels, by Gmail's id.
fn label_names(conn: &Connection, account_id: i64) -> Result<Vec<(String, String)>> {
    let mut statement = conn.prepare(
        "SELECT provider_id, name FROM gmail_labels WHERE account_id = ?1 AND kind = 'user'",
    )?;
    let names = statement
        .query_map(params![account_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names)
}

/// Where Outlook runs `item`. 0 for a Gmail filter, which has no order.
fn sequence(item: &ReadOnly) -> i64 {
    item.item["sequence"].as_i64().unwrap_or(0)
}

/// `item` in plain parts. `places` gives the `sequence` of each rule of the
/// account on Outlook.
fn summary(
    item: &ReadOnly,
    provider: SyncProvider,
    names: &[(String, String)],
    places: &[i64],
) -> ReadOnlyItem {
    let (name, rules_before, lines) = match provider {
        SyncProvider::Gmail => (String::new(), None, gmail_lines(&item.item, names)),
        SyncProvider::Outlook => (
            item.item["displayName"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            Some(places.iter().filter(|at| **at < sequence(item)).count()),
            outlook_lines(&item.item),
        ),
    };
    ReadOnlyItem {
        server_id: item.server_id.clone(),
        name,
        why: item.why,
        rules_before,
        lines,
    }
}

fn line(part: ItemPart, value: impl Into<String>) -> ItemLine {
    ItemLine {
        part,
        value: value.into(),
        except: false,
    }
}

/// A size in bytes as KB: whole KB when it is exact, else with two
/// decimals.
fn kb(bytes: i64) -> String {
    if bytes % 1024 == 0 {
        (bytes / 1024).to_string()
    } else {
        format!("{:.2}", bytes as f64 / 1024.0)
    }
}

/// The parts of Gmail filter `filter`. `names` gives the names of the
/// user's labels.
fn gmail_lines(filter: &Value, names: &[(String, String)]) -> Vec<ItemLine> {
    let criteria = &filter["criteria"];
    let text = |key: &str| {
        criteria[key]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let mut lines = Vec::new();
    for (key, part) in [
        ("from", ItemPart::From),
        ("to", ItemPart::To),
        ("subject", ItemPart::Subject),
        ("query", ItemPart::Search),
        ("negatedQuery", ItemPart::NotSearch),
    ] {
        if let Some(value) = text(key) {
            lines.push(line(part, value));
        }
    }
    if criteria["hasAttachment"].as_bool() == Some(true) {
        lines.push(line(ItemPart::Attachments, ""));
    }
    if let Some(size) = criteria["size"].as_i64() {
        lines.push(match criteria["sizeComparison"].as_str() {
            Some("larger") => line(ItemPart::Larger, kb(size)),
            Some("smaller") => line(ItemPart::Smaller, kb(size)),
            // Show the server's own words for a comparison that is not known.
            Some(other) => line(ItemPart::Condition, format!("size {other} {size}")),
            None => line(ItemPart::Condition, format!("size {size}")),
        });
    }
    let action = &filter["action"];
    let ids = |key: &str| {
        action[key]
            .as_array()
            .map(|ids| ids.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let named = |id: &str| {
        names
            .iter()
            .find(|(known, _)| known == id)
            .map_or_else(|| id.to_owned(), |(_, name)| name.clone())
    };
    for id in ids("addLabelIds") {
        lines.push(match id {
            "STARRED" => line(ItemPart::Star, ""),
            "TRASH" => line(ItemPart::Trash, ""),
            "IMPORTANT" => line(ItemPart::Important, ""),
            category if category.starts_with("CATEGORY_") => {
                let name = category.trim_start_matches("CATEGORY_").to_lowercase();
                line(ItemPart::Category, name)
            }
            label => line(ItemPart::Label, named(label)),
        });
    }
    for id in ids("removeLabelIds") {
        lines.push(match id {
            "INBOX" => line(ItemPart::SkipInbox, ""),
            "UNREAD" => line(ItemPart::MarkRead, ""),
            "SPAM" => line(ItemPart::NotSpam, ""),
            "IMPORTANT" => line(ItemPart::NotImportant, ""),
            label => line(ItemPart::Unlabel, named(label)),
        });
    }
    if let Some(to) = action["forward"]
        .as_str()
        .filter(|to| !to.trim().is_empty())
    {
        lines.push(line(ItemPart::Forward, to.trim()));
    }
    lines
}

/// The texts or addresses of Graph list `value`, joined.
fn joined(value: &Value) -> String {
    value
        .as_array()
        .map(|values| {
            values
                .iter()
                .filter_map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| value["emailAddress"]["address"].as_str().map(str::to_owned))
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// The parts of Graph predicates `predicates`, the conditions or the
/// exceptions of an inbox rule.
fn predicate_lines(predicates: &Value, except: bool) -> Vec<ItemLine> {
    let Some(predicates) = predicates.as_object() else {
        return Vec::new();
    };
    let mut keys = predicates.keys().collect::<Vec<_>>();
    // The order of the editor: who, then what, then the rest.
    let rank = |key: &str| match key {
        "fromAddresses" | "senderContains" => 0,
        "sentToAddresses" | "recipientContains" => 1,
        "subjectContains" => 2,
        "bodyContains" => 3,
        "hasAttachments" => 4,
        "withinSizeRange" => 5,
        _ => 6,
    };
    keys.sort_by_key(|key| (rank(key), (*key).clone()));
    let mut lines = Vec::new();
    for key in keys {
        let value = &predicates[key];
        let mut add = |part, value: String| {
            lines.push(ItemLine {
                part,
                value,
                except,
            });
        };
        match key.as_str() {
            "fromAddresses" | "senderContains" => add(ItemPart::From, joined(value)),
            "sentToAddresses" | "recipientContains" => add(ItemPart::To, joined(value)),
            "subjectContains" => add(ItemPart::Subject, joined(value)),
            "bodyContains" => add(ItemPart::Body, joined(value)),
            "hasAttachments" => {
                if value.as_bool() == Some(true) {
                    add(ItemPart::Attachments, String::new());
                }
            }
            "withinSizeRange" => {
                let least = value["minimumSize"].as_i64().unwrap_or(0);
                let most = value["maximumSize"].as_i64().unwrap_or(outlook::MOST_KB);
                if least > 0 {
                    add(ItemPart::Larger, (least - 1).to_string());
                }
                if most < outlook::MOST_KB {
                    add(ItemPart::Smaller, (most + 1).to_string());
                }
            }
            other => add(ItemPart::Condition, other.to_owned()),
        }
    }
    lines
}

/// The parts of Outlook inbox rule `rule`.
fn outlook_lines(rule: &Value) -> Vec<ItemLine> {
    let mut lines = predicate_lines(&rule["conditions"], false);
    lines.extend(predicate_lines(&rule["exceptions"], true));
    if let Some(actions) = rule["actions"].as_object() {
        let mut keys = actions.keys().collect::<Vec<_>>();
        keys.sort();
        // Stop here comes last, as it does in the editor.
        keys.sort_by_key(|key| *key == "stopProcessingRules");
        for key in keys {
            let value = &actions[key];
            let on = value.as_bool() == Some(true);
            lines.extend(match key.as_str() {
                "moveToFolder" => Some(line(ItemPart::Move, "")),
                "copyToFolder" => Some(line(ItemPart::Copy, "")),
                "delete" if on => Some(line(ItemPart::Trash, "")),
                "permanentDelete" if on => Some(line(ItemPart::DeleteForGood, "")),
                "markAsRead" if on => Some(line(ItemPart::MarkRead, "")),
                "stopProcessingRules" if on => Some(line(ItemPart::Stop, "")),
                "delete" | "permanentDelete" | "markAsRead" | "stopProcessingRules" => None,
                "markImportance" => Some(line(
                    ItemPart::Importance,
                    value.as_str().unwrap_or_default(),
                )),
                "assignCategories" => Some(line(ItemPart::Categories, joined(value))),
                "forwardTo" | "forwardAsAttachmentTo" | "redirectTo" => {
                    Some(line(ItemPart::Forward, joined(value)))
                }
                other => Some(line(ItemPart::Action, other)),
            });
        }
    }
    if rule["isEnabled"].as_bool() == Some(false) {
        lines.push(line(ItemPart::Off, ""));
    }
    lines
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
