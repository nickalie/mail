//! Rules as Outlook inbox rules, both ways, as Microsoft Graph keeps them.
//! A rule matches as Outlook matches. Graph combines different predicates
//! with AND, and the values of one predicate with OR. Thus a rule with "all"
//! uses each predicate once, and a rule with "any" uses one predicate with
//! all its values. The negated conditions of a rule with "all" go to
//! `exceptions`, any of which keeps a message out.
//!
//! Outlook keeps the name, on or off, Stop here and the order. Only the Show
//! in tabs stay on this device ([`local`]).

use super::state::Local;
use crate::models::{
    MailRule, ReadOnlyWhy, RuleAction, RuleCondition, RuleField, RuleHereWhy, RuleOp, SyncNote,
    roles,
};
use crate::server_rules::canonical as sorted;
use crate::server_rules::outlook::whole_address;
use serde_json::{Map, Value, json};

/// Graph keeps sizes in KB as 32-bit numbers.
pub(super) const MOST_KB: i64 = i32::MAX as i64;
/// The predicates that hold whole addresses.
const ADDRESSES: [&str; 2] = ["fromAddresses", "sentToAddresses"];
/// The predicates that hold text.
const TEXTS: [&str; 4] = [
    "senderContains",
    "recipientContains",
    "subjectContains",
    "bodyContains",
];
/// The actions that send mail to someone.
const FORWARDS: [&str; 3] = ["forwardTo", "forwardAsAttachmentTo", "redirectTo"];

/// A folder of the account, and its id in Graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// The app's id.
    pub local: i64,
    /// Graph's id.
    pub graph: String,
    pub role: Option<String>,
}

/// What the mapping of one Outlook account's rules needs to know: the
/// folders that Graph knows, which the caller finds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    pub account_id: i64,
    pub folders: Vec<Folder>,
}

impl Context {
    fn by_local(&self, id: i64) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.local == id)
    }

    fn by_graph(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.graph == id)
    }

    fn by_role(&self, role: &str) -> Option<&Folder> {
        self.folders
            .iter()
            .find(|folder| folder.role.as_deref() == Some(role))
    }

    fn is_trash(&self, id: &str) -> bool {
        self.by_graph(id)
            .is_some_and(|folder| folder.role.as_deref() == Some(roles::TRASH))
    }
}

/// One condition as a Graph predicate tests it.
enum Predicate {
    /// A predicate that holds a list, and one value for it.
    List(&'static str, Value),
    Attachments,
    /// The least and the most KB.
    Size(i64, i64),
}

/// `condition` as a Graph predicate, or why Outlook can't test it.
fn predicate(condition: &RuleCondition) -> std::result::Result<Predicate, RuleHereWhy> {
    let value = condition.value.trim();
    let name = match (condition.field, condition.op) {
        (RuleField::Size, op) => {
            let kb = crate::rules::kilobytes(&condition.value).ok_or(RuleHereWhy::Unsupported)?;
            return match op {
                RuleOp::Over if kb < MOST_KB => Ok(Predicate::Size(kb + 1, MOST_KB)),
                RuleOp::Under if kb > 0 && kb <= MOST_KB => Ok(Predicate::Size(0, kb - 1)),
                RuleOp::Over | RuleOp::Under => Err(RuleHereWhy::Size),
                _ => Err(RuleHereWhy::Unsupported),
            };
        }
        (RuleField::Attachments, RuleOp::Exists) => return Ok(Predicate::Attachments),
        (RuleField::Attachments, _) => return Err(RuleHereWhy::Unsupported),
        (RuleField::To | RuleField::Cc | RuleField::MailingList | RuleField::Header, _) => {
            return Err(RuleHereWhy::Field);
        }
        (RuleField::From, RuleOp::Is) if whole_address(value) => "fromAddresses",
        (RuleField::ToOrCc, RuleOp::Is) if whole_address(value) => "sentToAddresses",
        (RuleField::From, RuleOp::Contains) => "senderContains",
        (RuleField::ToOrCc, RuleOp::Contains) => "recipientContains",
        (RuleField::Subject, RuleOp::Contains) => "subjectContains",
        (RuleField::Body, RuleOp::Contains) => "bodyContains",
        (_, RuleOp::Matches) => return Err(RuleHereWhy::Pattern),
        (_, RuleOp::Is | RuleOp::StartsWith | RuleOp::EndsWith) => {
            return Err(RuleHereWhy::Compare);
        }
        _ => return Err(RuleHereWhy::Unsupported),
    };
    if value.is_empty() {
        return Err(RuleHereWhy::Unsupported);
    }
    Ok(Predicate::List(
        name,
        if ADDRESSES.contains(&name) {
            json!({ "emailAddress": { "address": value } })
        } else {
            json!(value)
        },
    ))
}

/// Puts `predicate` in `predicates`. A list takes more values only when
/// `lists`, else each predicate is there once.
fn put(
    predicates: &mut Map<String, Value>,
    predicate: Predicate,
    lists: bool,
) -> std::result::Result<(), RuleHereWhy> {
    let (name, value) = match predicate {
        Predicate::List(name, value) => {
            match predicates.get_mut(name) {
                Some(Value::Array(values)) if lists => values.push(value),
                Some(_) => return Err(RuleHereWhy::Combined),
                None => {
                    predicates.insert(name.into(), json!([value]));
                }
            }
            return Ok(());
        }
        Predicate::Attachments => ("hasAttachments", json!(true)),
        Predicate::Size(least, most) => (
            "withinSizeRange",
            json!({ "minimumSize": least, "maximumSize": most }),
        ),
    };
    if predicates.contains_key(name) {
        return Err(RuleHereWhy::Combined);
    }
    predicates.insert(name.into(), value);
    Ok(())
}

/// Graph predicates by name.
type Predicates = Map<String, Value>;

/// The `conditions` and `exceptions` of the inbox rule for `rule`.
fn predicates(rule: &MailRule) -> std::result::Result<(Predicates, Predicates), RuleHereWhy> {
    let mut conditions = Map::new();
    let mut exceptions = Map::new();
    for condition in &rule.conditions {
        let predicate = predicate(condition)?;
        match (rule.match_all, condition.negate) {
            // Any exception keeps a message out, as each negated condition
            // of "all" does.
            (true, true) => put(&mut exceptions, predicate, true)?,
            (true, false) => put(&mut conditions, predicate, false)?,
            (false, true) => return Err(RuleHereWhy::Combined),
            (false, false) => put(&mut conditions, predicate, true)?,
        }
    }
    // Graph combines predicates with AND.
    if !rule.match_all && conditions.len() > 1 {
        return Err(RuleHereWhy::Combined);
    }
    if conditions.is_empty() {
        return Err(RuleHereWhy::Unsupported);
    }
    Ok((conditions, exceptions))
}

/// The `actions` of the inbox rule for `rule`.
fn actions(
    rule: &MailRule,
    context: &Context,
) -> std::result::Result<Map<String, Value>, RuleHereWhy> {
    let mut actions = Map::new();
    let file = |actions: &mut Map<String, Value>, key: &str, value: Value| {
        if actions.contains_key("moveToFolder") || actions.contains_key("delete") {
            return Err(RuleHereWhy::Action);
        }
        actions.insert(key.into(), value);
        Ok(())
    };
    for action in &rule.actions {
        match action {
            // Tabs are this device's alone.
            RuleAction::ShowIn { .. } => {}
            RuleAction::Move { folder } => {
                let found = context.by_local(*folder).ok_or(RuleHereWhy::Folder)?;
                if found.role.as_deref() == Some(roles::TRASH) {
                    file(&mut actions, "delete", json!(true))?;
                } else {
                    file(&mut actions, "moveToFolder", json!(found.graph))?;
                }
            }
            // As archiving does in the app.
            RuleAction::Archive => {
                let found = context
                    .by_role(roles::ARCHIVE)
                    .or_else(|| context.by_role(roles::ALL))
                    .ok_or(RuleHereWhy::Folder)?;
                file(&mut actions, "moveToFolder", json!(found.graph))?;
            }
            RuleAction::Trash => file(&mut actions, "delete", json!(true))?,
            RuleAction::Junk => {
                let found = context.by_role(roles::SPAM).ok_or(RuleHereWhy::Folder)?;
                file(&mut actions, "moveToFolder", json!(found.graph))?;
            }
            RuleAction::MarkRead => {
                actions.insert("markAsRead".into(), json!(true));
            }
            // Inbox rules can't flag mail, IMAP keywords aren't Outlook
            // categories, and copies are JMAP's.
            RuleAction::Star | RuleAction::Label { .. } | RuleAction::Copy { .. } => {
                return Err(RuleHereWhy::Action);
            }
        }
    }
    if actions.is_empty() {
        return Err(RuleHereWhy::Action);
    }
    if rule.stop {
        actions.insert("stopProcessingRules".into(), json!(true));
    }
    Ok(actions)
}

/// The Outlook inbox rule that does what `rule` does, as Outlook matches,
/// or why the rule stays on this device. The inbox rule has no id and no
/// `sequence`: the order is the pass's.
pub fn render(rule: &MailRule, context: &Context) -> std::result::Result<Value, RuleHereWhy> {
    if rule.account_id.is_none() {
        return Err(RuleHereWhy::AllAccounts);
    }
    if rule.conditions.is_empty() {
        return Err(RuleHereWhy::Unsupported);
    }
    let (conditions, exceptions) = predicates(rule)?;
    let actions = actions(rule, context)?;
    let mut item = json!({
        "displayName": rule.name,
        "isEnabled": rule.enabled,
        "conditions": conditions,
        "actions": actions,
    });
    if !exceptions.is_empty() {
        item["exceptions"] = Value::Object(exceptions);
    }
    Ok(item)
}

/// The fields of `value`, an object, that hold something, but Graph's own
/// annotations. Addresses keep only the address.
fn filled(value: Option<&Value>) -> Map<String, Value> {
    let Some(object) = value.and_then(Value::as_object) else {
        return Map::new();
    };
    object
        .iter()
        .filter(|(key, value)| {
            !key.starts_with('@')
                && match value {
                    Value::Null | Value::Bool(false) => false,
                    Value::String(text) => !text.is_empty(),
                    Value::Array(items) => !items.is_empty(),
                    Value::Object(fields) => !fields.is_empty(),
                    _ => true,
                }
        })
        .map(|(key, value)| {
            let value = match (ADDRESSES.contains(&key.as_str()), value) {
                (true, Value::Array(entries)) => Value::Array(
                    entries
                        .iter()
                        .map(|entry| match entry.pointer("/emailAddress/address") {
                            Some(address) => json!({ "emailAddress": { "address": address } }),
                            None => entry.clone(),
                        })
                        .collect(),
                ),
                _ => value.clone(),
            };
            (key.clone(), value)
        })
        .collect()
}

/// An inbox rule as the app compares it: what it does and when, its name
/// and whether it is on, without its id, its place and what Graph tells
/// about it. A move to Deleted Items is a delete, which Outlook does so.
pub fn canonical(item: &Value, context: &Context) -> Value {
    let mut canonical = Map::new();
    canonical.insert(
        "displayName".into(),
        item.get("displayName").cloned().unwrap_or(json!("")),
    );
    canonical.insert("isEnabled".into(), json!(item["isEnabled"] != false));
    for key in ["conditions", "exceptions"] {
        let predicates = filled(item.get(key));
        if !predicates.is_empty() {
            canonical.insert(key.into(), Value::Object(predicates));
        }
    }
    let mut actions = filled(item.get("actions"));
    if actions
        .get("moveToFolder")
        .and_then(Value::as_str)
        .is_some_and(|id| context.is_trash(id))
    {
        actions.remove("moveToFolder");
        actions.insert("delete".into(), json!(true));
    }
    canonical.insert("actions".into(), Value::Object(actions));
    sorted(&Value::Object(canonical))
}

/// The conditions of Graph `predicates`, negated for exceptions, and
/// whether all must hold, or why rules can't test them so.
fn parse_predicates(
    predicates: &Map<String, Value>,
    negate: bool,
) -> std::result::Result<(bool, Vec<RuleCondition>), ReadOnlyWhy> {
    let condition = |field, op, value: &str| RuleCondition {
        field,
        header: String::new(),
        op,
        value: value.to_owned(),
        negate,
    };
    let mut conditions = Vec::new();
    let mut lists = false;
    for (name, value) in predicates {
        let name = name.as_str();
        if ADDRESSES.contains(&name) || TEXTS.contains(&name) {
            let values = value.as_array().ok_or(ReadOnlyWhy::Condition)?;
            lists |= values.len() > 1;
            let field = match name {
                "fromAddresses" | "senderContains" => RuleField::From,
                "sentToAddresses" | "recipientContains" => RuleField::ToOrCc,
                "subjectContains" => RuleField::Subject,
                _ => RuleField::Body,
            };
            for value in values {
                let (op, text) = if ADDRESSES.contains(&name) {
                    (RuleOp::Is, value.pointer("/emailAddress/address"))
                } else {
                    (RuleOp::Contains, Some(value))
                };
                let text = text.and_then(Value::as_str).ok_or(ReadOnlyWhy::Condition)?;
                conditions.push(condition(field, op, text));
            }
            continue;
        }
        match name {
            "hasAttachments" if *value == true => {
                conditions.push(condition(RuleField::Attachments, RuleOp::Exists, ""));
            }
            "withinSizeRange" => {
                let least = value["minimumSize"].as_i64().unwrap_or(0);
                let most = value["maximumSize"].as_i64().unwrap_or(0);
                let (op, kb) = match (least, most) {
                    (1.., MOST_KB) => (RuleOp::Over, least - 1),
                    (0, 0..MOST_KB) => (RuleOp::Under, most + 1),
                    _ => return Err(ReadOnlyWhy::Combined),
                };
                conditions.push(condition(RuleField::Size, op, &kb.to_string()));
            }
            _ => return Err(ReadOnlyWhy::Condition),
        }
    }
    if conditions.is_empty() {
        return Err(ReadOnlyWhy::NoConditions);
    }
    // Any of the exceptions keeps a message out, as each negated condition
    // of "all" does.
    if negate || !lists {
        return Ok((true, conditions));
    }
    // One predicate with several values is "any" of them.
    if predicates.len() == 1 {
        return Ok((false, conditions));
    }
    Err(ReadOnlyWhy::Combined)
}

/// The actions of Graph `actions`, and Stop here, or why rules can't do
/// them.
fn parse_actions(
    actions: &Map<String, Value>,
    context: &Context,
) -> std::result::Result<(Vec<RuleAction>, bool), ReadOnlyWhy> {
    if FORWARDS.iter().any(|key| actions.contains_key(*key)) {
        return Err(ReadOnlyWhy::Forward);
    }
    if actions.contains_key("permanentDelete") {
        return Err(ReadOnlyWhy::DeleteForGood);
    }
    if actions.contains_key("assignCategories") {
        return Err(ReadOnlyWhy::Categories);
    }
    if actions.contains_key("markImportance") {
        return Err(ReadOnlyWhy::Importance);
    }
    const KNOWN: [&str; 4] = [
        "moveToFolder",
        "delete",
        "markAsRead",
        "stopProcessingRules",
    ];
    if actions.keys().any(|key| !KNOWN.contains(&key.as_str())) {
        return Err(ReadOnlyWhy::Action);
    }
    let mut parsed = Vec::new();
    if let Some(id) = actions.get("moveToFolder") {
        let id = id.as_str().ok_or(ReadOnlyWhy::Action)?;
        let found = context.by_graph(id).ok_or(ReadOnlyWhy::Missing)?;
        parsed.push(match found.role.as_deref() {
            Some(roles::ARCHIVE) => RuleAction::Archive,
            Some(roles::SPAM) => RuleAction::Junk,
            Some(roles::TRASH) => RuleAction::Trash,
            _ => RuleAction::Move {
                folder: found.local,
            },
        });
    }
    if actions.get("delete") == Some(&Value::Bool(true)) {
        parsed.push(RuleAction::Trash);
    }
    if actions.get("markAsRead") == Some(&Value::Bool(true)) {
        parsed.push(RuleAction::MarkRead);
    }
    let stop = actions.get("stopProcessingRules") == Some(&Value::Bool(true));
    // A rule needs an action, and files mail away once.
    if parsed.is_empty()
        || parsed
            .iter()
            .filter(|action| crate::rules::files_away(action))
            .count()
            > 1
    {
        return Err(ReadOnlyWhy::Action);
    }
    Ok((parsed, stop))
}

/// Why an inbox rule that renders as `why` stays on Outlook as it is.
fn read_only(why: RuleHereWhy) -> ReadOnlyWhy {
    match why {
        RuleHereWhy::Folder | RuleHereWhy::Label => ReadOnlyWhy::Missing,
        RuleHereWhy::Action | RuleHereWhy::Labels => ReadOnlyWhy::Action,
        RuleHereWhy::Combined => ReadOnlyWhy::Combined,
        _ => ReadOnlyWhy::Condition,
    }
}

/// Why Outlook lets no app change `item`, an inbox rule as Graph lists it,
/// if it does so. [`canonical`] leaves out these marks.
pub fn locked(item: &Value) -> Option<ReadOnlyWhy> {
    if item["isReadOnly"] == true {
        Some(ReadOnlyWhy::Locked)
    } else if item["hasError"] == true {
        Some(ReadOnlyWhy::Error)
    } else {
        None
    }
}

/// `item`, an inbox rule as Graph lists it, as a rule of the context's
/// account, or why it stays on Outlook as it is. It becomes a rule only when
/// the rule renders back to the same canonical inbox rule.
pub fn parse(item: &Value, context: &Context) -> std::result::Result<MailRule, ReadOnlyWhy> {
    if let Some(why) = locked(item) {
        return Err(why);
    }
    let canonical = canonical(item, context);
    let empty = Map::new();
    let (actions, stop) =
        parse_actions(canonical["actions"].as_object().unwrap_or(&empty), context)?;
    let Some(predicates) = canonical.get("conditions").and_then(Value::as_object) else {
        return Err(ReadOnlyWhy::NoConditions);
    };
    let (match_all, mut conditions) = parse_predicates(predicates, false)?;
    if let Some(exceptions) = canonical.get("exceptions").and_then(Value::as_object) {
        // Rules with "any" have no negated conditions.
        if !match_all {
            return Err(ReadOnlyWhy::Combined);
        }
        conditions.extend(parse_predicates(exceptions, true)?.1);
    }
    let rule = MailRule {
        id: 0,
        account_id: Some(context.account_id),
        name: canonical["displayName"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        enabled: canonical["isEnabled"] != false,
        match_all,
        conditions,
        actions,
        stop,
    };
    match render(&rule, context) {
        Ok(rendered) if self::canonical(&rendered, context) == canonical => Ok(rule),
        Ok(_) => Err(ReadOnlyWhy::Combined),
        Err(why) => Err(read_only(why)),
    }
}

/// What the editor tells under `condition` of a rule that syncs with
/// Outlook, where Outlook matches a little differently.
pub fn note(condition: &RuleCondition) -> Option<SyncNote> {
    match (condition.field, condition.op) {
        // Outlook compares whole addresses as the rule does, and it can't do
        // the other comparisons: such a rule runs only on this device.
        (_, RuleOp::Matches | RuleOp::StartsWith | RuleOp::EndsWith | RuleOp::Is) => None,
        (RuleField::From | RuleField::ToOrCc | RuleField::Subject | RuleField::Body, _) => {
            Some(SyncNote::Differently)
        }
        (RuleField::Attachments, _) => Some(SyncNote::Attachments),
        (RuleField::Size, _) => Some(SyncNote::Size),
        _ => None,
    }
}

/// What the editor tells about `rule`, which syncs with Outlook, beside the
/// notes of its conditions. Outlook goes on to the next rule after a move
/// unless the rule stops the rules.
pub fn notes(rule: &MailRule) -> Vec<SyncNote> {
    let mut notes = Vec::new();
    if !rule.stop && rule.actions.iter().any(crate::rules::files_away) {
        notes.push(SyncNote::AfterMove);
    }
    notes
}

/// The digest of the fields of `rule` that sync with Outlook.
pub fn digest(rule: &MailRule) -> String {
    super::digest(&json!({
        "name": rule.name,
        "enabled": rule.enabled,
        "stop": rule.stop,
        "matchAll": rule.match_all,
        "conditions": rule.conditions,
        "actions": super::synced_actions(rule),
    }))
}

/// The parts of `rule` that Outlook can't keep.
pub fn local(rule: &MailRule) -> Local {
    Local {
        tabs: super::tabs(rule),
        ..Local::default()
    }
}

#[cfg(test)]
#[path = "outlook_tests.rs"]
mod tests;
