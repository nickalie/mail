//! The rules that sort mail, for agents (#238). An agent sees the rules of
//! the accounts it can see. It changes and runs only those that sort Inboxes
//! it can read and move or copy mail only to folders it can see. Archive,
//! Trash and Spam stay open, as in move_messages.

use super::{
    Answer, Arguments, Changes, Failure, NOT_SHARED, RateLimiter, Scope, between_markers,
    encode_list_cursor, limit_changes, list_cursor, message_count, one_line, turned_off,
};
use crate::agents::rule_words::{
    ACTIONS, MAX_ACTIONS, MAX_CONDITIONS, MAX_NAME_CHARS, MAX_RUN, MAX_VALUE_CHARS, comparison,
    comparison_word, comparison_words, field, field_word, field_words,
};
use flectar_mail_core::{
    Core,
    agent_rules::{RuleChange, only_switched},
    ai::clean_untrusted,
    models::{
        AgentAccess, Label, MailProtocol, MailRule, RuleAction, RuleCondition, RuleField,
        RuleHereWhy, RuleOp, ServerRules, ServerRulesState, roles,
    },
    rules::{files_away, is_valid_header_name, is_valid_pattern},
};
use serde_json::{Map, Value, json};
use std::sync::Mutex;

/// Where the user does what agents cannot.
const IN_SETTINGS: &str = "The user can do it in Flectar Mail, in Settings, Rules.";
const CHANGED_MEANWHILE: &str = "The rules changed just now, so nothing was done. Call \
list_rules, then try again.";
const UNDO: &str = "The user can undo it in Settings, AI agents, for a week.";

fn failed<T>(text: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Failed(text.into()))
}

fn refused<T>(text: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Refused(text.into()))
}

/// Every rule, and the labels they can name.
struct Rules {
    all: Vec<MailRule>,
    labels: Vec<Label>,
}

impl Rules {
    async fn load(core: &Core) -> Result<Self, Failure> {
        Ok(Self {
            all: core.mail_rules().await?,
            labels: core.list_labels().await?,
        })
    }

    /// The rules agents may see, in order: those for every account, and
    /// those of the accounts agents can see.
    fn visible<'a>(&'a self, scope: &'a Scope) -> impl Iterator<Item = &'a MailRule> {
        self.all.iter().filter(|rule| sees(scope, rule))
    }

    fn find(&self, scope: &Scope, rule_id: i64) -> Result<&MailRule, Failure> {
        let rule = self.all.iter().find(|rule| rule.id == rule_id);
        match rule {
            Some(rule) if sees(scope, rule) => Ok(rule),
            Some(_) => refused(NOT_SHARED),
            None => failed(format!("There is no rule with id {rule_id}.")),
        }
    }

    /// [`Self::find`] for a rule the agent means to change or run.
    fn find_to_change(&self, scope: &Scope, rule_id: i64) -> Result<&MailRule, Failure> {
        let rule = self.find(scope, rule_id)?;
        match out_of_reach(scope, rule) {
            Some(why) => refused(format!(
                "Agents cannot change or run rule {rule_id}: {why}. {IN_SETTINGS}"
            )),
            None => Ok(rule),
        }
    }
}

fn sees(scope: &Scope, rule: &MailRule) -> bool {
    rule.account_id
        .is_none_or(|account_id| scope.account(account_id).is_some())
}

/// Why agents cannot change or run `rule`, if they cannot: it sorts mail they
/// cannot read, or files mail where they cannot see it or others may.
fn out_of_reach(scope: &Scope, rule: &MailRule) -> Option<&'static str> {
    match rule.account_id {
        None if !scope.every_receiving_account => {
            return Some("it sorts the mail of every account, and agents cannot see all of them");
        }
        Some(account_id) if scope.account(account_id).is_none() => {
            return Some("agents cannot see its account");
        }
        _ => {}
    }
    let hides_inbox = |account_id: &i64| scope.hidden_inboxes.contains(account_id);
    if sorted_accounts(scope, rule).iter().any(hides_inbox) {
        return Some("it sorts mail in an Inbox agents cannot read");
    }
    for action in &rule.actions {
        let (RuleAction::Move { folder } | RuleAction::Copy { folder }) = action else {
            continue;
        };
        if scope.hidden_folders.contains(folder) {
            return Some("it files mail in a folder agents cannot see");
        }
        if scope.folder(*folder).is_some() && !scope.owns(*folder) {
            return Some("it files mail in a folder other people may share");
        }
    }
    None
}

/// Checks that agents may make `rule`, and that its account, folders, labels
/// and category are there.
fn check(scope: &Scope, labels: &[Label], rule: &MailRule) -> Result<(), Failure> {
    let account = match rule.account_id {
        Some(account_id) => Some(
            scope
                .account(account_id)
                .ok_or_else(|| Failure::Refused(NOT_SHARED.to_owned()))?,
        ),
        None => None,
    };
    if account.is_some_and(|account| account.protocol == MailProtocol::Local) {
        return failed("Mail on this device is only kept, so rules cannot sort it.");
    }
    if account.is_none() && scope.every_receiving_account && sorted_accounts(scope, rule).is_empty()
    {
        return failed("There is no email account for a rule to sort.");
    }
    for (index, action) in rule.actions.iter().enumerate() {
        let number = index + 1;
        match action {
            RuleAction::Move { folder: folder_id } | RuleAction::Copy { folder: folder_id } => {
                let Some(account) = account else {
                    return failed(format!(
                        "Action {number}: folders belong to one account, so only a rule with \
                         an account_id can move or copy mail."
                    ));
                };
                let Some(folder) = scope.folder(*folder_id) else {
                    return refused(format!(
                        "Action {number}: folder {folder_id} is not one agents can see. Use a \
                         folder from list_folders."
                    ));
                };
                if folder.account_id != account.id {
                    return refused(format!(
                        "Action {number}: folder {folder_id} belongs to another account. Use one \
                         of account {}.",
                        account.id
                    ));
                }
                if folder.role.is_some() {
                    return failed(format!(
                        "Action {number}: a rule moves or copies mail only to a folder without \
                         a role. Use the action archive, trash or junk for those places."
                    ));
                }
                if matches!(action, RuleAction::Copy { .. })
                    && account.protocol != MailProtocol::Jmap
                {
                    return failed(format!(
                        "Action {number}: this account keeps each message in one folder, so it \
                         cannot copy mail. Use move."
                    ));
                }
            }
            RuleAction::Label { label: label_id } => {
                let label = labels
                    .iter()
                    .find(|label| label.id == *label_id && !label.is_auto);
                let Some(label) = label else {
                    return failed(format!(
                        "Action {number}: there is no label with id {label_id}. Use one from \
                         list_labels. For a category, use show_in."
                    ));
                };
                if label.owner_account_id.is_some() && label.owner_account_id != rule.account_id {
                    return failed(format!(
                        "Action {number}: label {label_id} belongs to another account than the \
                         rule."
                    ));
                }
            }
            RuleAction::ShowIn { tab } => {
                if !categories(labels).iter().any(|(key, _)| key == tab) {
                    return failed(format!(
                        "Action {number}: category must be important, other or one that \
                         list_rules gives."
                    ));
                }
            }
            RuleAction::MarkRead
            | RuleAction::Star
            | RuleAction::Archive
            | RuleAction::Trash
            | RuleAction::Junk => {}
        }
    }
    if let Some(why) = out_of_reach(scope, rule) {
        return refused(format!(
            "Agents cannot make this rule: {why}. {IN_SETTINGS}"
        ));
    }
    if rule
        .actions
        .iter()
        .filter(|action| files_away(action))
        .count()
        > 1
    {
        return failed("A rule takes only one of move, archive, trash and junk.");
    }
    let shows = |action: &&RuleAction| matches!(action, RuleAction::ShowIn { .. });
    if rule.actions.iter().filter(shows).count() > 1 {
        return failed("A rule takes show_in only once.");
    }
    Ok(())
}

/// The categories of the Inbox a rule can show mail in, by key, with the
/// names of the automatic ones.
fn categories(labels: &[Label]) -> Vec<(String, String)> {
    let mut categories = vec![
        ("important".to_owned(), "Important".to_owned()),
        ("other".to_owned(), "Other".to_owned()),
    ];
    categories.extend(
        labels
            .iter()
            .filter(|label| label.is_auto)
            .map(|label| (format!("label:{}", label.id), one_line(&label.name))),
    );
    categories
}

// What agents pass.

/// The arguments or fields `given` holds. One that is null is left out, as
/// [`Arguments`] reads it.
fn given_keys(given: &Map<String, Value>) -> impl Iterator<Item = &str> {
    given
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, _)| key.as_str())
}

/// Fails on an argument or field `known` does not name, such as a negation
/// that would turn a rule around if it were left out of it.
fn only_known(what: &str, given: &Map<String, Value>, known: &[&str]) -> Result<(), Failure> {
    match given_keys(given).find(|key| !known.contains(key)) {
        Some(key) => failed(format!(
            "{what} takes no {}. It takes {}.",
            one_line(key),
            known.join(", ")
        )),
        None => Ok(()),
    }
}

/// One line of text, without what surrounds it.
fn line(name: &str, text: &str, longest: usize) -> Result<String, Failure> {
    exact_line(name, text.trim(), longest)
}

/// One line of text, as written.
fn exact_line(name: &str, text: &str, longest: usize) -> Result<String, Failure> {
    if text.chars().count() > longest {
        return failed(format!("{name} takes {longest} characters at most."));
    }
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return failed(format!("{name} must be one line."));
    }
    if clean_untrusted(text) != text {
        return failed(format!(
            "{name} holds invisible characters, which the user could not check."
        ));
    }
    Ok(text.to_owned())
}

fn rule_name(arguments: Arguments<'_>) -> Result<Option<String>, Failure> {
    let Some(name) = arguments.string("name")? else {
        return Ok(None);
    };
    let name = line("name", name, MAX_NAME_CHARS)?;
    if name.is_empty() {
        return failed("name is empty.");
    }
    Ok(Some(name))
}

/// Whose mail the rule sorts: `Some(None)` for every account's, and `None`
/// when the agent does not say.
fn sorted_account(arguments: Arguments<'_>) -> Result<Option<Option<i64>>, Failure> {
    match (
        arguments.integer("account_id")?,
        arguments.boolean("all_accounts")?,
    ) {
        (Some(_), true) => failed("Pass account_id or all_accounts, not both."),
        (Some(account_id), false) => Ok(Some(Some(account_id))),
        (None, true) => Ok(Some(None)),
        (None, false) => Ok(None),
    }
}

fn new_rule_account(arguments: Arguments<'_>) -> Result<Option<i64>, Failure> {
    sorted_account(arguments)?.ok_or_else(|| {
        Failure::Failed("Pass account_id, or all_accounts as true for every account.".into())
    })
}

fn match_all(arguments: Arguments<'_>) -> Result<Option<bool>, Failure> {
    match arguments.string("match")? {
        None => Ok(None),
        Some("all") => Ok(Some(true)),
        Some("any") => Ok(Some(false)),
        Some(_) => failed("match must be all or any."),
    }
}

/// The list `name`, of 1 to `most` objects. `None` when it is left out.
fn objects<'a>(
    arguments: Arguments<'a>,
    name: &str,
    most: usize,
) -> Result<Option<Vec<&'a Map<String, Value>>>, Failure> {
    let wrong = || Failure::Failed(format!("{name} must be a list of 1 to {most} objects."));
    match arguments.0.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(list)) if (1..=most).contains(&list.len()) => list
            .iter()
            .map(|item| item.as_object().ok_or_else(wrong))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(wrong()),
    }
}

fn conditions(arguments: Arguments<'_>) -> Result<Option<Vec<RuleCondition>>, Failure> {
    let Some(list) = objects(arguments, "conditions", MAX_CONDITIONS)? else {
        return Ok(None);
    };
    list.into_iter()
        .enumerate()
        .map(|(index, given)| condition(index + 1, given))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn condition(number: usize, given: &Map<String, Value>) -> Result<RuleCondition, Failure> {
    let what = format!("Condition {number}");
    only_known(&what, given, &["field", "comparison", "value", "header"])?;
    let given = Arguments(given);
    let Some(field) = given.string("field")?.and_then(field) else {
        return failed(format!(
            "{what}: field must be one of {}.",
            field_words().join(", ")
        ));
    };
    let Some((op, negate)) = given
        .string("comparison")?
        .and_then(|word| comparison(field, word))
    else {
        return failed(format!(
            "{what}: the comparison for {} must be one of {}.",
            field_word(field),
            comparison_words(field).join(", ")
        ));
    };
    let header = given.string("header")?.unwrap_or_default().trim();
    if field == RuleField::Header {
        if !is_valid_header_name(header) {
            return failed(format!(
                "{what}: header must name a header, such as X-Spam-Flag."
            ));
        }
    } else if !header.is_empty() {
        return failed(format!("{what}: only the field header takes a header."));
    }
    // A size comes as a number too.
    let value = match given.0.get("value") {
        Some(Value::Number(number)) if field == RuleField::Size => number.to_string(),
        _ => given.string("value")?.unwrap_or_default().to_owned(),
    };
    let name = format!("{what}: value");
    // A pattern is kept as written, as the rule editor keeps it: spaces can
    // matter in it.
    let text = match op {
        RuleOp::Matches => exact_line(&name, &value, MAX_VALUE_CHARS)?,
        _ => line(&name, &value, MAX_VALUE_CHARS)?,
    };
    let value = match op {
        RuleOp::Exists if text.is_empty() => text,
        RuleOp::Exists => {
            return failed(format!(
                "{what}: {} takes no value.",
                comparison_word(op, negate)
            ));
        }
        RuleOp::Over | RuleOp::Under if text.parse::<u32>().is_ok() => text,
        RuleOp::Over | RuleOp::Under => {
            return failed(format!("{what}: value must be a size in KB, such as 500."));
        }
        RuleOp::Matches if !text.trim().is_empty() && is_valid_pattern(&text) => text,
        RuleOp::Matches => {
            return failed(format!(
                "{what}: value is not a regular expression Flectar Mail can use. It takes no \
                 look-around and no backreferences."
            ));
        }
        _ if text.is_empty() => {
            return failed(format!("{what}: value must say what to look for."));
        }
        _ => text,
    };
    Ok(RuleCondition {
        field,
        header: header.to_owned(),
        op,
        value,
        negate,
    })
}

fn actions(arguments: Arguments<'_>) -> Result<Option<Vec<RuleAction>>, Failure> {
    let Some(list) = objects(arguments, "actions", MAX_ACTIONS)? else {
        return Ok(None);
    };
    list.into_iter()
        .enumerate()
        .map(|(index, given)| action(index + 1, given))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn action(number: usize, given: &Map<String, Value>) -> Result<RuleAction, Failure> {
    let what = format!("Action {number}");
    let fields = Arguments(given);
    let word = fields.string("action")?.unwrap_or_default();
    let target = match word {
        "move" | "copy" => Some("folder_id"),
        "label" => Some("label_id"),
        "show_in" => Some("category"),
        _ => None,
    };
    let id = |name: &str| {
        fields
            .integer(name)?
            .ok_or_else(|| Failure::Failed(format!("{what}: {word} needs {name}.")))
    };
    let action = match word {
        "move" => RuleAction::Move {
            folder: id("folder_id")?,
        },
        "copy" => RuleAction::Copy {
            folder: id("folder_id")?,
        },
        "label" => RuleAction::Label {
            label: id("label_id")?,
        },
        "mark_read" => RuleAction::MarkRead,
        "star" => RuleAction::Star,
        "archive" => RuleAction::Archive,
        "trash" => RuleAction::Trash,
        "junk" => RuleAction::Junk,
        "show_in" => RuleAction::ShowIn {
            tab: fields
                .string("category")?
                .ok_or_else(|| Failure::Failed(format!("{what}: show_in needs category.")))?
                .to_owned(),
        },
        _ => {
            return failed(format!(
                "{what}: action must be one of {}.",
                ACTIONS.join(", ")
            ));
        }
    };
    let mut known = vec!["action"];
    known.extend(target);
    only_known(&format!("{what}: {word}"), given, &known)?;
    Ok(action)
}

// What agents read.

/// The value of `condition` as agents read it: cleaned, but a pattern keeps
/// the spaces around it, as `condition` takes them.
fn shown(condition: &RuleCondition) -> String {
    let clean = one_line(&condition.value);
    if condition.op == RuleOp::Matches && clean == condition.value.trim_matches(' ') {
        condition.value.clone()
    } else {
        clean
    }
}

/// `given`, with the conditions that came back as agents read them as they
/// are in `before`: what was cleaned away for agents stays in the rule.
fn kept(before: &[RuleCondition], given: Vec<RuleCondition>) -> Vec<RuleCondition> {
    given
        .into_iter()
        .map(|given| {
            before
                .iter()
                .find(|condition| {
                    given
                        == RuleCondition {
                            header: one_line(&condition.header),
                            value: shown(condition),
                            ..(*condition).clone()
                        }
                })
                .cloned()
                .unwrap_or(given)
        })
        .collect()
}

/// What an account's server does with its rules: a word, if only the user
/// can decide what happens there, and the same for the agent to read.
fn server_state(checked: Option<&ServerRules>) -> (&'static str, bool, &'static str) {
    match checked.map(|checked| &checked.state) {
        None => ("app", false, "its rules run in the app"),
        Some(ServerRulesState::Unavailable) => (
            "unavailable",
            false,
            "its server cannot run rules, so they run in the app",
        ),
        Some(ServerRulesState::Runs) => ("runs", false, "its server runs the rules it can"),
        Some(ServerRulesState::Allow) => (
            "allow",
            true,
            "its server can run some rules after the user allows it",
        ),
        Some(ServerRulesState::Changed) => (
            "changed",
            true,
            "the rules on its server were changed elsewhere, and the user decides if Flectar \
             Mail replaces them",
        ),
        Some(ServerRulesState::Others) => (
            "others",
            true,
            "its server runs rules of another device, and the user decides if Flectar Mail \
             replaces them",
        ),
        Some(ServerRulesState::RunBefore(_)) => (
            "run_before",
            true,
            "its server runs the user's own filters, and the user decides if these rules run \
             before them",
        ),
        Some(ServerRulesState::Edited) => (
            "edited",
            true,
            "the rules on its server were changed elsewhere, and the user decides if Flectar \
             Mail replaces those changes",
        ),
        Some(ServerRulesState::Alongside) => (
            "alongside",
            true,
            "its server runs the user's own filters, and the user decides if these rules run \
             beside them",
        ),
        Some(ServerRulesState::Failed(_)) => (
            "failed",
            false,
            "its server did not take the rules, and Settings, Rules tells the user why",
        ),
    }
}

/// Where `rule` runs for an account, and why it runs only in the app.
fn place(rule: &MailRule, checked: Option<&ServerRules>) -> (&'static str, Option<&'static str>) {
    if !rule.enabled {
        return ("off", None);
    }
    let Some(checked) = checked.filter(|checked| checked.state == ServerRulesState::Runs) else {
        return ("app", Some(server_state(checked).2));
    };
    if checked.on_server.contains(&rule.id) {
        return ("server", None);
    }
    let why = checked
        .here
        .iter()
        .find(|here| here.rule_id == rule.id)
        .map_or(
            "Flectar Mail has not put it on the server yet",
            |here| match here.why {
                RuleHereWhy::Pattern => "the server cannot look for patterns as Flectar Mail does",
                RuleHereWhy::Attachments => {
                    "the server cannot tell attachments as Flectar Mail does"
                }
                RuleHereWhy::Case => "the server cannot ignore the case of this text",
                RuleHereWhy::Name => {
                    "the server cannot compare names. An address with its @ can run there"
                }
                RuleHereWhy::Folder => "the server cannot file mail into one of its folders",
                RuleHereWhy::Label => "the server cannot keep one of its labels",
                RuleHereWhy::Unsupported => "the server cannot do all it asks",
                RuleHereWhy::After => {
                    "a rule above it runs in the app, and the server runs its rules first"
                }
                RuleHereWhy::Text => "the server does not compare text as Flectar Mail does",
                RuleHereWhy::Address => {
                    "the server only compares whole addresses in From, or in To or Cc"
                }
                RuleHereWhy::Combined => {
                    "the server cannot combine its conditions as Flectar Mail does"
                }
                RuleHereWhy::Size => "the server measures message size another way",
                RuleHereWhy::Order => {
                    "the server would run it even after a rule above it files mail away or \
                     stops the rules"
                }
                RuleHereWhy::Field => "the server cannot test one of the parts it tests",
                RuleHereWhy::Compare => {
                    "the server cannot compare the whole text, or its start or end"
                }
                RuleHereWhy::Quote => "the server cannot look for a quotation mark",
                RuleHereWhy::Action => "the server cannot do one of its actions",
                RuleHereWhy::Labels => "a Gmail filter adds only one label",
                RuleHereWhy::AllAccounts => "it sorts the mail of all accounts",
                RuleHereWhy::Twin => "another synced rule does the same thing",
                RuleHereWhy::Limit => "the server keeps no more filters",
            },
        );
    ("app", Some(why))
}

/// The accounts agents can see whose mail `rule` sorts. Only its own rules
/// sort a shared mailbox.
fn sorted_accounts(scope: &Scope, rule: &MailRule) -> Vec<i64> {
    scope
        .accounts
        .iter()
        .filter(|account| account.protocol != MailProtocol::Local)
        .filter(|account| match rule.account_id {
            Some(account_id) => account_id == account.id,
            None => !account.shared,
        })
        .map(|account| account.id)
        .collect()
}

/// `rule` as data, with the fields the tools that change it take.
fn rule_json(scope: &Scope, labels: &[Label], servers: &[ServerRules], rule: &MailRule) -> Value {
    let conditions = rule
        .conditions
        .iter()
        .map(|condition| {
            let mut given = json!({
                "field": field_word(condition.field),
                "comparison": comparison_word(condition.op, condition.negate),
            });
            if condition.field == RuleField::Header {
                given["header"] = one_line(&condition.header).into();
            }
            if condition.op != RuleOp::Exists {
                given["value"] = shown(condition).into();
            }
            given
        })
        .collect::<Vec<_>>();
    let actions = rule
        .actions
        .iter()
        .map(|action| match action {
            // A folder agents cannot see stays without its id.
            RuleAction::Move { folder } => json!({
                "action": "move", "folder_id": scope.folder(*folder).map(|folder| folder.id),
            }),
            RuleAction::Copy { folder } => json!({
                "action": "copy", "folder_id": scope.folder(*folder).map(|folder| folder.id),
            }),
            RuleAction::Label { label } => json!({ "action": "label", "label_id": label }),
            RuleAction::MarkRead => json!({ "action": "mark_read" }),
            RuleAction::Star => json!({ "action": "star" }),
            RuleAction::Archive => json!({ "action": "archive" }),
            RuleAction::Trash => json!({ "action": "trash" }),
            RuleAction::Junk => json!({ "action": "junk" }),
            RuleAction::ShowIn { tab } => {
                json!({ "action": "show_in", "category": one_line(tab) })
            }
        })
        .collect::<Vec<_>>();
    let runs = sorted_accounts(scope, rule)
        .into_iter()
        .map(|account_id| {
            let (place, why) = place(rule, server_of(servers, account_id));
            json!({ "account_id": account_id, "where": place, "why": why })
        })
        .collect::<Vec<_>>();
    let cannot_change = out_of_reach(scope, rule);
    json!({
        "id": rule.id,
        "name": one_line(&rule.name),
        "enabled": rule.enabled,
        "account_id": rule.account_id,
        "all_accounts": rule.account_id.is_none(),
        "match": if rule.match_all { "all" } else { "any" },
        "conditions": conditions,
        "actions": actions,
        "stop": rule.stop,
        "problem": problem(scope, labels, rule),
        "runs": runs,
        "agents_can_change": cannot_change.is_none(),
        "why_not": cannot_change,
    })
}

/// What keeps `rule` from running as written, as Settings marks it.
fn problem(scope: &Scope, labels: &[Label], rule: &MailRule) -> Option<&'static str> {
    rule.actions.iter().find_map(|action| match action {
        RuleAction::Move { folder } | RuleAction::Copy { folder } => {
            (scope.folder(*folder).is_none() && !scope.hidden_folders.contains(folder))
                .then_some("its folder is gone")
        }
        RuleAction::Label { label } => {
            (!labels.iter().any(|known| known.id == *label)).then_some("its label is gone")
        }
        RuleAction::ShowIn { tab } => (!categories(labels).iter().any(|(key, _)| key == tab))
            .then_some("its category is gone"),
        _ => None,
    })
}

fn server_of(servers: &[ServerRules], account_id: i64) -> Option<&ServerRules> {
    servers
        .iter()
        .find(|server| server.account_id == account_id)
}

/// `rule` for an agent to read, in lines of their own.
fn rule_text(
    scope: &Scope,
    labels: &[Label],
    servers: &[ServerRules],
    place_in_order: usize,
    rule: &MailRule,
) -> String {
    let conditions = rule
        .conditions
        .iter()
        .map(|condition| {
            let mut words = vec![field_word(condition.field).to_owned()];
            if condition.field == RuleField::Header {
                words.push(one_line(&condition.header));
            }
            words.push(comparison_word(condition.op, condition.negate).to_owned());
            if condition.op != RuleOp::Exists {
                words.push(format!("\"{}\"", shown(condition)));
            }
            words.join(" ")
        })
        .collect::<Vec<_>>()
        .join(if rule.match_all { " and " } else { " or " });
    let folder = |folder_id: &i64| match scope.folder(*folder_id) {
        Some(folder) => format!("folder {} ({})", folder.id, one_line(&folder.display_name)),
        None if scope.hidden_folders.contains(folder_id) => "a folder agents cannot see".to_owned(),
        None => "a folder that is gone".to_owned(),
    };
    let actions = rule
        .actions
        .iter()
        .map(|action| match action {
            RuleAction::Move { folder: id } => format!("move to {}", folder(id)),
            RuleAction::Copy { folder: id } => format!("copy to {}", folder(id)),
            RuleAction::Label { label: id } => match labels.iter().find(|label| label.id == *id) {
                Some(label) => format!("label {id} ({})", one_line(&label.name)),
                None => "a label that is gone".to_owned(),
            },
            RuleAction::MarkRead => "mark_read".to_owned(),
            RuleAction::Star => "star".to_owned(),
            RuleAction::Archive => "archive".to_owned(),
            RuleAction::Trash => "trash".to_owned(),
            RuleAction::Junk => "junk".to_owned(),
            RuleAction::ShowIn { tab } => {
                match categories(labels).into_iter().find(|(key, _)| key == tab) {
                    Some((key, name)) => format!("show_in {key} ({name})"),
                    None => "show_in a category that is gone".to_owned(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![
        format!(
            "{place_in_order}. Rule {}: {} ({}, {})",
            rule.id,
            one_line(&rule.name),
            match rule.account_id {
                Some(account_id) => format!("account {account_id}"),
                None => "every account".to_owned(),
            },
            if rule.enabled { "on" } else { "off" },
        ),
        format!("If: {conditions}"),
        format!(
            "Then: {actions}{}",
            if rule.stop {
                ", and stop the rules after it"
            } else {
                ""
            }
        ),
    ];
    if rule.enabled {
        for account_id in sorted_accounts(scope, rule) {
            let runs = match place(rule, server_of(servers, account_id)) {
                ("server", _) => "on the server, also while Flectar Mail is closed".to_owned(),
                (_, why) => format!(
                    "only in the app, as {}",
                    why.unwrap_or("its server does not run it")
                ),
            };
            lines.push(format!("Runs for account {account_id}: {runs}"));
        }
    }
    if let Some(why) = out_of_reach(scope, rule) {
        lines.push(format!("Agents cannot change or run it: {why}"));
    }
    lines.join("\n")
}

/// A rule's words can come from a sender, as "Create rule" names a rule
/// after one.
fn marked(text: &str) -> String {
    between_markers(
        "holds the user's rules, whose names and words can come from email",
        text,
    )
}

/// What a tool that changed a rule answers.
fn changed_rule(
    scope: &Scope,
    labels: &[Label],
    servers: &[ServerRules],
    rule: &MailRule,
    text: String,
    change: Option<RuleChange>,
) -> Answer {
    Answer {
        text,
        structured: json!({ "rule": rule_json(scope, labels, servers, rule) }),
        account_id: rule.account_id,
        folder_id: None,
        items: 1,
        changes: Changes {
            rule_change: change,
            ..Changes::NONE
        },
    }
}

// The tools.

pub(super) async fn list_rules(core: &Core, scope: &Scope) -> Result<Answer, Failure> {
    let rules = Rules::load(core).await?;
    let servers = core.server_rules().await?;
    let visible = rules.visible(scope).collect::<Vec<_>>();
    let mut parts = Vec::new();
    if visible.is_empty() {
        parts.push("There are no rules.".to_owned());
    } else {
        let lines = visible
            .iter()
            .enumerate()
            .map(|(index, rule)| rule_text(scope, &rules.labels, &servers, index + 1, rule))
            .collect::<Vec<_>>();
        parts.push(marked(&lines.join("\n\n")));
    }
    let mut accounts = Vec::new();
    for account in &scope.accounts {
        if account.protocol == MailProtocol::Local {
            continue;
        }
        let (state, needs_user, words) = server_state(server_of(&servers, account.id));
        if needs_user {
            parts.push(format!(
                "Account {}: {words}. Only the user can decide it, in Flectar Mail, in \
                 Settings, Rules. Until then, its rules run in the app.",
                account.id
            ));
        }
        accounts.push(json!({
            "account_id": account.id,
            "server": state,
            "needs_user": needs_user,
            "about": words,
        }));
    }
    let categories = categories(&rules.labels);
    parts.push(format!(
        "Categories for show_in: {}.",
        categories
            .iter()
            .map(|(key, name)| format!("{key} ({name})"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    Ok(Answer {
        text: parts.join("\n\n"),
        structured: json!({
            "rules": visible
                .iter()
                .map(|rule| rule_json(scope, &rules.labels, &servers, rule))
                .collect::<Vec<_>>(),
            "accounts": accounts,
            "categories": categories
                .iter()
                .map(|(key, name)| json!({ "category": key, "name": name }))
                .collect::<Vec<_>>(),
        }),
        account_id: None,
        folder_id: None,
        items: visible.len(),
        changes: Changes::NONE,
    })
}

pub(super) async fn create_rule(
    core: &Core,
    access: &AgentAccess,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    allowed(access)?;
    only_known(
        "create_rule",
        arguments.0,
        &[
            "name",
            "account_id",
            "all_accounts",
            "match",
            "conditions",
            "actions",
            "stop",
            "enabled",
        ],
    )?;
    let missing = |name: &str| Failure::Failed(format!("{name} is missing."));
    let rule = MailRule {
        id: 0,
        account_id: new_rule_account(arguments)?,
        name: rule_name(arguments)?.ok_or_else(|| missing("name"))?,
        enabled: arguments.optional_boolean("enabled")?.unwrap_or(true),
        match_all: match_all(arguments)?.unwrap_or(true),
        conditions: conditions(arguments)?.ok_or_else(|| missing("conditions"))?,
        actions: actions(arguments)?.ok_or_else(|| missing("actions"))?,
        stop: arguments.boolean("stop")?,
    };
    let labels = core.list_labels().await?;
    check(scope, &labels, &rule)?;
    // Read before the save: after it, a failure would lose the undo.
    let servers = core.server_rules().await?;
    let Some((saved, change)) = core.save_agent_rule(rule, None).await? else {
        return failed(CHANGED_MEANWHILE);
    };
    let text = format!(
        "Made rule {}{}. It sorts mail that arrives from now on. {UNDO}",
        saved.id,
        if saved.enabled {
            ""
        } else {
            ", which is off until you or the user turn it on"
        }
    );
    Ok(changed_rule(
        scope,
        &labels,
        &servers,
        &saved,
        text,
        Some(change),
    ))
}

pub(super) async fn update_rule(
    core: &Core,
    access: &AgentAccess,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    allowed(access)?;
    only_known(
        "update_rule",
        arguments.0,
        &[
            "rule_id",
            "name",
            "account_id",
            "all_accounts",
            "match",
            "conditions",
            "actions",
            "stop",
            "enabled",
        ],
    )?;
    let rule_id = arguments.required_integer("rule_id")?;
    let rules = Rules::load(core).await?;
    let before = rules.find_to_change(scope, rule_id)?.clone();
    if given_keys(arguments.0).count() < 2 {
        return failed("Pass what to change, such as enabled, name, conditions or actions.");
    }
    let rule = MailRule {
        id: before.id,
        account_id: sorted_account(arguments)?.unwrap_or(before.account_id),
        name: rule_name(arguments)?
            .filter(|name| *name != one_line(&before.name))
            .unwrap_or_else(|| before.name.clone()),
        enabled: arguments
            .optional_boolean("enabled")?
            .unwrap_or(before.enabled),
        match_all: match_all(arguments)?.unwrap_or(before.match_all),
        conditions: conditions(arguments)?.map_or_else(
            || before.conditions.clone(),
            |given| kept(&before.conditions, given),
        ),
        actions: actions(arguments)?.unwrap_or_else(|| before.actions.clone()),
        stop: arguments.optional_boolean("stop")?.unwrap_or(before.stop),
    };
    let servers = core.server_rules().await?;
    if rule == before {
        let text = format!("Rule {rule_id} is like that already, so nothing changed.");
        return Ok(changed_rule(
            scope,
            &rules.labels,
            &servers,
            &before,
            text,
            None,
        ));
    }
    // As in Settings, a rule whose folder is gone can still be turned off.
    if !only_switched(&before, &rule) {
        check(scope, &rules.labels, &rule)?;
    }
    let Some((saved, change)) = core.save_agent_rule(rule, Some(before)).await? else {
        return failed(CHANGED_MEANWHILE);
    };
    Ok(changed_rule(
        scope,
        &rules.labels,
        &servers,
        &saved,
        format!("Changed rule {rule_id}. {UNDO}"),
        Some(change),
    ))
}

pub(super) async fn delete_rule(
    core: &Core,
    access: &AgentAccess,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    allowed(access)?;
    only_known("delete_rule", arguments.0, &["rule_id"])?;
    let rule_id = arguments.required_integer("rule_id")?;
    let rules = Rules::load(core).await?;
    let rule = rules.find_to_change(scope, rule_id)?.clone();
    let account_id = rule.account_id;
    let Some(change) = core.delete_agent_rule(rule).await? else {
        return failed(CHANGED_MEANWHILE);
    };
    Ok(Answer {
        text: format!("Deleted rule {rule_id}. {UNDO}"),
        structured: json!({ "rule_id": rule_id }),
        account_id,
        folder_id: None,
        items: 1,
        changes: Changes {
            rule_change: Some(change),
            ..Changes::NONE
        },
    })
}

pub(super) async fn reorder_rules(
    core: &Core,
    access: &AgentAccess,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    allowed(access)?;
    only_known("reorder_rules", arguments.0, &["rule_ids"])?;
    let wanted = arguments.ids("rule_ids")?.unwrap_or_default();
    let rules = Rules::load(core).await?;
    for &rule_id in &wanted {
        rules.find(scope, rule_id)?;
    }
    let visible = rules.visible(scope).collect::<Vec<_>>();
    if let Some(left_out) = visible.iter().find(|rule| !wanted.contains(&rule.id)) {
        return failed(format!(
            "rule_ids must hold every rule list_rules gives, and rule {} is missing.",
            left_out.id
        ));
    }
    // The same rules go before a rule agents cannot change as before.
    for (index, fixed) in visible.iter().enumerate() {
        let Some(why) = out_of_reach(scope, fixed) else {
            continue;
        };
        let crossed = wanted
            .iter()
            .take_while(|rule_id| **rule_id != fixed.id)
            .copied()
            .collect::<Vec<_>>();
        let same = crossed.len() == index
            && visible[..index]
                .iter()
                .all(|rule| crossed.contains(&rule.id));
        if !same {
            return refused(format!(
                "Rule {} keeps its place, and no rule moves past it, as agents cannot change it: \
                 {why}. {IN_SETTINGS}",
                fixed.id
            ));
        }
    }
    // Rules agents cannot see keep their places among the others.
    let before = rules.all.iter().map(|rule| rule.id).collect::<Vec<_>>();
    let mut next = wanted.iter().copied();
    let after = rules
        .all
        .iter()
        .map(|rule| {
            if sees(scope, rule) {
                next.next().unwrap_or(rule.id)
            } else {
                rule.id
            }
        })
        .collect::<Vec<_>>();
    let (text, change) = if after == before {
        (
            "The rules are in that order already, so nothing changed.".to_owned(),
            None,
        )
    } else {
        let Some(change) = core.reorder_agent_rules(before, after).await? else {
            return failed(CHANGED_MEANWHILE);
        };
        (
            format!("Changed the order of the rules. {UNDO}"),
            Some(change),
        )
    };
    Ok(Answer {
        text,
        items: wanted.len(),
        structured: json!({ "rule_ids": wanted }),
        account_id: None,
        folder_id: None,
        changes: Changes {
            rule_change: change,
            ..Changes::NONE
        },
    })
}

pub(super) async fn preview_rule(
    core: &Core,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    only_known(
        "preview_rule",
        arguments.0,
        &[
            "rule_id",
            "account_id",
            "all_accounts",
            "match",
            "conditions",
        ],
    )?;
    let given = conditions(arguments)?;
    let rule = match (arguments.integer("rule_id")?, given) {
        (Some(rule_id), None) if given_keys(arguments.0).count() == 1 => {
            Rules::load(core).await?.find(scope, rule_id)?.clone()
        }
        (None, Some(conditions)) => MailRule {
            id: 0,
            account_id: new_rule_account(arguments)?,
            name: "Preview".into(),
            enabled: true,
            match_all: match_all(arguments)?.unwrap_or(true),
            conditions,
            actions: Vec::new(),
            stop: false,
        },
        _ => {
            return failed(
                "Pass only a rule_id, or conditions with an account_id or all_accounts.",
            );
        }
    };
    if !sees(scope, &rule) {
        return refused(NOT_SHARED);
    }
    let accounts = sorted_accounts(scope, &rule)
        .into_iter()
        .filter(|account_id| {
            scope.folders.iter().any(|folder| {
                folder.account_id == *account_id && folder.role.as_deref() == Some(roles::INBOX)
            })
        })
        .collect::<Vec<_>>();
    if accounts.is_empty() {
        return refused("Agents cannot read the Inbox that rule sorts.");
    }
    // What a rule does with the mail does not matter for the count, and a
    // folder that is gone must not keep it from counting.
    let counted = MailRule {
        actions: vec![RuleAction::MarkRead],
        ..rule.clone()
    };
    let found = core
        .agent_rule_matches(counted, scope.readable(), None)
        .await?;
    let matches = found.messages.len();
    Ok(Answer {
        text: format!(
            "It matches {} in the Inbox now.{}{}",
            message_count(matches),
            unknown_text(found.unknown),
            if rule.account_id.is_none() {
                " Only the Inboxes agents can read are counted."
            } else {
                ""
            }
        ),
        structured: json!({
            "matches": matches,
            "unknown": found.unknown,
            "account_ids": accounts,
        }),
        account_id: rule.account_id,
        folder_id: None,
        items: matches,
        changes: Changes::NONE,
    })
}

fn unknown_text(unknown: usize) -> String {
    match unknown {
        0 => String::new(),
        unknown => format!(
            " It cannot tell about {} yet, as a part of them that it looks at is not downloaded.",
            message_count(unknown)
        ),
    }
}

pub(super) async fn run_rule(
    core: &Core,
    access: &AgentAccess,
    limiter: &Mutex<RateLimiter>,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    allowed(access)?;
    only_known("run_rule", arguments.0, &["rule_id", "limit", "cursor"])?;
    let rule_id = arguments.required_integer("rule_id")?;
    let limit = match arguments.integer("limit")? {
        None => None,
        Some(limit) => Some(
            usize::try_from(limit)
                .ok()
                .filter(|limit| (1..=MAX_RUN).contains(limit))
                .ok_or_else(|| Failure::Failed(format!("limit must be from 1 to {MAX_RUN}.")))?,
        ),
    };
    let cursor = list_cursor(arguments.string("cursor")?)?;
    let rules = Rules::load(core).await?;
    let rule = rules.find_to_change(scope, rule_id)?.clone();
    if let Some(problem) = problem(scope, &rules.labels, &rule) {
        return failed(format!(
            "Rule {rule_id} cannot run as written: {problem}. Change its actions first."
        ));
    }
    let found = core
        .agent_rule_matches(rule.clone(), scope.readable(), cursor)
        .await?;
    let matched = found.messages.len();
    let count = limit.map_or(matched, |limit| limit.min(matched));
    if count > MAX_RUN {
        return failed(format!(
            "Rule {rule_id} matches {matched} messages in the Inbox, and agents can change \
             {MAX_RUN} messages a minute. Nothing was done. Pass limit as {MAX_RUN} to run it on \
             the newest, then wait a minute and pass the cursor from the result to go on."
        ));
    }
    let account_id = rule.account_id;
    if count == 0 {
        return Ok(Answer {
            text: format!(
                "Rule {rule_id} matches no{} mail in the Inbox now, so nothing was done.{}",
                if cursor.is_some() { " more" } else { "" },
                unknown_text(found.unknown)
            ),
            structured: json!({
                "messages": 0, "left": 0, "unknown": found.unknown, "next_cursor": null,
            }),
            account_id,
            folder_id: None,
            items: 0,
            changes: Changes::NONE,
        });
    }
    limit_changes(limiter, count)?;
    let messages = &found.messages[..count];
    let run = core
        .run_agent_rule(
            rule,
            messages.iter().map(|message| message.message_id).collect(),
        )
        .await?;
    let left = matched - count;
    let next_cursor = messages
        .last()
        .filter(|_| left > 0)
        .copied()
        .map(encode_list_cursor);
    let more = match &next_cursor {
        Some(cursor) => format!(
            " It matches {} more. To go on with older ones, pass cursor {cursor}.",
            message_count(left)
        ),
        None => String::new(),
    };
    let mut trouble = String::new();
    if run.refused > 0 {
        trouble.push_str(&format!(
            " A folder does not let {} change as the rule says.",
            message_count(run.refused)
        ));
    }
    if run.failed {
        trouble.push_str(" Not all of its actions worked.");
    }
    Ok(Answer {
        text: format!(
            "Ran rule {rule_id} on {}.{trouble}{more}{} {UNDO}",
            message_count(count),
            unknown_text(found.unknown)
        ),
        structured: json!({
            "messages": count,
            "changed": run.changed,
            "refused": run.refused,
            "failed": run.failed,
            "left": left,
            "unknown": found.unknown,
            "next_cursor": next_cursor,
        }),
        account_id,
        folder_id: None,
        items: count,
        changes: Changes {
            action_ids: run.action_ids,
            label_changes: run.label_changes,
            rule_change: None,
        },
    })
}

fn allowed(access: &AgentAccess) -> Result<(), Failure> {
    if access.can_manage_rules {
        Ok(())
    } else {
        Err(Failure::Refused(turned_off("Managing rules")))
    }
}
