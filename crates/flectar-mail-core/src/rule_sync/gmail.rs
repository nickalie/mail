//! Rules as Gmail filters, both ways. A filter matches as Gmail matches:
//! words of names, addresses and text, and To also looks at Bcc. A rule
//! with "all" of its conditions, each one that a filter has a field for,
//! uses those fields. Other rules become a Gmail search in `query`, which
//! the app writes only from the templates of [`Term::query`], and reads back
//! only when they give the same search again.
//!
//! Gmail keeps no name, no order, no "off" and no Stop here: these stay on
//! the device that set them ([`local`]). A filter that comes from Gmail gets
//! a name from its first condition ([`name`]).

use super::state::Local;
use crate::db::repo;
use crate::error::Result;
use crate::models::{
    MailRule, ReadOnlyWhy, RuleAction, RuleCondition, RuleField, RuleHereWhy, RuleOp, SyncNote,
    roles,
};
use crate::server_rules::canonical as sorted;
use crate::server_rules::outlook::whole_address;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// Gmail keeps sizes as 32-bit numbers.
const MOST_BYTES: i64 = i32::MAX as i64;
/// Words that a Gmail search reads as operators.
const OPERATORS: [&str; 3] = ["OR", "AND", "AROUND"];

/// A Gmail label of the user's, and what it is in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserLabel {
    /// Gmail's id for it, such as "Label_7".
    pub id: String,
    /// The app's folder for it.
    pub folder: Option<i64>,
    /// The app's label for it.
    pub label: Option<i64>,
}

/// What the mapping of one Gmail account's rules needs to know.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    pub account_id: i64,
    pub labels: Vec<UserLabel>,
    /// The account's folders, and their roles.
    pub roles: HashMap<i64, Option<String>>,
}

impl Context {
    /// The labels and folders of account `account_id`.
    pub fn load(conn: &Connection, account_id: i64) -> Result<Self> {
        let mut statement = conn.prepare(
            "SELECT provider_id, folder_id, local_label_id FROM gmail_labels
             WHERE account_id = ?1 AND kind = 'user'
             ORDER BY provider_id",
        )?;
        let labels = statement
            .query_map(params![account_id], |row| {
                Ok(UserLabel {
                    id: row.get(0)?,
                    folder: row.get(1)?,
                    label: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let roles = repo::folders::list(conn, Some(account_id))?
            .into_iter()
            .map(|folder| (folder.id, folder.role))
            .collect();
        Ok(Self {
            account_id,
            labels,
            roles,
        })
    }
}

/// One condition as Gmail tests it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    From(String),
    /// To, Cc and Bcc.
    To(String),
    Cc(String),
    Subject(String),
    List(String),
    /// Words anywhere in the message.
    Body(String),
    Attachment,
    /// A size in bytes.
    Larger(i64),
    Smaller(i64),
}

impl Term {
    /// The term in a Gmail search: the templates.
    fn query(&self) -> String {
        match self {
            Self::From(value) => format!("from:\"{value}\""),
            Self::To(value) => format!("to:\"{value}\""),
            Self::Cc(value) => format!("cc:\"{value}\""),
            Self::Subject(value) => format!("subject:\"{value}\""),
            Self::List(value) => format!("list:\"{value}\""),
            Self::Body(value) => format!("\"{value}\""),
            Self::Attachment => "has:attachment".into(),
            Self::Larger(bytes) => format!("larger:{bytes}"),
            Self::Smaller(bytes) => format!("smaller:{bytes}"),
        }
    }

    /// The filter's field for the term, if it has one.
    fn field(&self) -> Option<&'static str> {
        match self {
            Self::From(_) => Some("from"),
            Self::To(_) => Some("to"),
            Self::Subject(_) => Some("subject"),
            Self::Attachment => Some("hasAttachment"),
            Self::Larger(_) | Self::Smaller(_) => Some("size"),
            Self::Cc(_) | Self::List(_) | Self::Body(_) => None,
        }
    }

    /// Whether a field can hold the term as it is, without a Gmail search
    /// reading more in it.
    fn plain(&self) -> bool {
        match self {
            Self::From(value) | Self::To(value) | Self::Subject(value) => plain(value),
            _ => true,
        }
    }

    fn is_size(&self) -> bool {
        matches!(self, Self::Larger(_) | Self::Smaller(_))
    }

    /// The term as a rule's condition.
    fn condition(&self, negate: bool) -> RuleCondition {
        let address = |value: &str| {
            if whole_address(value) {
                RuleOp::Is
            } else {
                RuleOp::Contains
            }
        };
        let (field, op, value) = match self {
            Self::From(value) => (RuleField::From, address(value), value.clone()),
            Self::To(value) => (RuleField::ToOrCc, address(value), value.clone()),
            Self::Cc(value) => (RuleField::Cc, address(value), value.clone()),
            Self::Subject(value) => (RuleField::Subject, RuleOp::Contains, value.clone()),
            Self::List(value) => (RuleField::MailingList, RuleOp::Contains, value.clone()),
            Self::Body(value) => (RuleField::Body, RuleOp::Contains, value.clone()),
            Self::Attachment => (RuleField::Attachments, RuleOp::Exists, String::new()),
            Self::Larger(bytes) => (RuleField::Size, RuleOp::Over, (bytes / 1024).to_string()),
            Self::Smaller(bytes) => (RuleField::Size, RuleOp::Under, (bytes / 1024).to_string()),
        };
        RuleCondition {
            field,
            header: String::new(),
            op,
            value,
            negate,
        }
    }
}

/// Makes a term from its value.
type Make = fn(String) -> Term;

/// Whether `value` is plain words, which a Gmail search reads as words and
/// nothing more.
fn plain(value: &str) -> bool {
    !value.contains(['"', '(', ')', '{', '}', ':'])
        && value
            .split_whitespace()
            .all(|word| !OPERATORS.contains(&word) && !word.starts_with(['-', '+']))
}

/// `condition` as Gmail tests it, or why Gmail can't.
fn term(condition: &RuleCondition) -> std::result::Result<Term, RuleHereWhy> {
    let value = condition.value.trim();
    match condition.field {
        RuleField::Size => {
            let bytes = crate::rules::kilobytes(&condition.value)
                .ok_or(RuleHereWhy::Unsupported)?
                .checked_mul(1024)
                .filter(|bytes| *bytes <= MOST_BYTES)
                .ok_or(RuleHereWhy::Size)?;
            match condition.op {
                RuleOp::Over => Ok(Term::Larger(bytes)),
                RuleOp::Under => Ok(Term::Smaller(bytes)),
                _ => Err(RuleHereWhy::Unsupported),
            }
        }
        RuleField::Attachments if condition.op == RuleOp::Exists => Ok(Term::Attachment),
        RuleField::Attachments => Err(RuleHereWhy::Unsupported),
        RuleField::To | RuleField::Header => Err(RuleHereWhy::Field),
        RuleField::From
        | RuleField::ToOrCc
        | RuleField::Cc
        | RuleField::Subject
        | RuleField::MailingList
        | RuleField::Body => {
            let address = matches!(
                condition.field,
                RuleField::From | RuleField::ToOrCc | RuleField::Cc
            );
            match condition.op {
                RuleOp::Contains => {}
                RuleOp::Is if address && whole_address(value) => {}
                RuleOp::Matches => return Err(RuleHereWhy::Pattern),
                RuleOp::Is | RuleOp::StartsWith | RuleOp::EndsWith => {
                    return Err(RuleHereWhy::Compare);
                }
                RuleOp::Exists | RuleOp::Over | RuleOp::Under => {
                    return Err(RuleHereWhy::Unsupported);
                }
            }
            if value.is_empty() || value.chars().any(char::is_control) {
                return Err(RuleHereWhy::Unsupported);
            }
            if value.contains('"') {
                return Err(RuleHereWhy::Quote);
            }
            let value = value.to_owned();
            Ok(match condition.field {
                RuleField::From => Term::From(value),
                RuleField::ToOrCc => Term::To(value),
                RuleField::Cc => Term::Cc(value),
                RuleField::Subject => Term::Subject(value),
                RuleField::MailingList => Term::List(value),
                _ => Term::Body(value),
            })
        }
    }
}

/// The filter's criteria for `conditions`, all or any of which must hold.
fn criteria(
    match_all: bool,
    conditions: &[RuleCondition],
) -> std::result::Result<Map<String, Value>, RuleHereWhy> {
    if conditions.is_empty() {
        return Err(RuleHereWhy::Unsupported);
    }
    // Any of one condition is all of it.
    let match_all = match_all || conditions.len() == 1;
    let terms = conditions
        .iter()
        .map(|condition| Ok((term(condition)?, condition.negate)))
        .collect::<std::result::Result<Vec<_>, RuleHereWhy>>()?;
    // A filter compares one size.
    if match_all && terms.iter().filter(|(term, _)| term.is_size()).count() > 1 {
        return Err(RuleHereWhy::Combined);
    }
    let mut fields = Vec::new();
    let structured = match_all
        && terms.iter().all(|(term, negate)| {
            let field = term.field();
            let fits =
                !negate && term.plain() && field.is_some_and(|field| !fields.contains(&field));
            fields.extend(field);
            fits
        });
    let mut criteria = Map::new();
    if structured {
        for (term, _) in &terms {
            let (key, value) = match term {
                Term::From(value) => ("from", json!(value)),
                Term::To(value) => ("to", json!(value)),
                Term::Subject(value) => ("subject", json!(value)),
                Term::Attachment => ("hasAttachment", json!(true)),
                Term::Larger(bytes) => {
                    criteria.insert("sizeComparison".into(), json!("larger"));
                    ("size", json!(bytes))
                }
                Term::Smaller(bytes) => {
                    criteria.insert("sizeComparison".into(), json!("smaller"));
                    ("size", json!(bytes))
                }
                Term::Cc(_) | Term::List(_) | Term::Body(_) => unreachable!("no field"),
            };
            criteria.insert(key.into(), value);
        }
        return Ok(criteria);
    }
    let query = terms
        .iter()
        .map(|(term, negate)| format!("{}{}", if *negate { "-" } else { "" }, term.query()))
        .collect::<Vec<_>>()
        .join(" ");
    let query = if !match_all && terms.len() > 1 {
        // Braces hold terms any of which will do.
        format!("{{{query}}}")
    } else {
        query
    };
    criteria.insert("query".into(), json!(query));
    Ok(criteria)
}

/// What `rule` does to a message's labels: the labels it adds, and the ones
/// it takes off.
fn labels(
    rule: &MailRule,
    context: &Context,
) -> std::result::Result<(Vec<String>, Vec<String>), RuleHereWhy> {
    fn put(list: &mut Vec<String>, label: &str) {
        if !list.iter().any(|kept| kept == label) {
            list.push(label.to_owned());
        }
    }
    let mut add = Vec::new();
    let mut remove = Vec::new();
    let mut user_labels = 0;
    for action in &rule.actions {
        match action {
            // Tabs are this device's alone.
            RuleAction::ShowIn { .. } => {}
            RuleAction::MarkRead => put(&mut remove, "UNREAD"),
            RuleAction::Star => put(&mut add, "STARRED"),
            RuleAction::Archive => put(&mut remove, "INBOX"),
            RuleAction::Trash => put(&mut add, "TRASH"),
            RuleAction::Label { label } => {
                let found = context
                    .labels
                    .iter()
                    .find(|user| user.label == Some(*label))
                    .ok_or(RuleHereWhy::Label)?;
                put(&mut add, &found.id);
                user_labels += 1;
            }
            RuleAction::Move { folder } => match context.roles.get(folder) {
                None => return Err(RuleHereWhy::Folder),
                Some(Some(role)) => match role.as_str() {
                    // As archiving does in the app.
                    roles::ARCHIVE | roles::ALL => put(&mut remove, "INBOX"),
                    roles::TRASH => put(&mut add, "TRASH"),
                    // A filter can't add SPAM, and the others are no place
                    // for mail to arrive in.
                    _ => return Err(RuleHereWhy::Action),
                },
                Some(None) => {
                    let found = context
                        .labels
                        .iter()
                        .find(|user| user.folder == Some(*folder))
                        .ok_or(RuleHereWhy::Folder)?;
                    put(&mut add, &found.id);
                    put(&mut remove, "INBOX");
                    user_labels += 1;
                }
            },
            // A filter can't send mail to Spam, and copies are JMAP's.
            RuleAction::Junk | RuleAction::Copy { .. } => return Err(RuleHereWhy::Action),
        }
    }
    // "Only one user-defined label is allowed per filter."
    if user_labels > 1 {
        return Err(RuleHereWhy::Labels);
    }
    if add.is_empty() && remove.is_empty() {
        return Err(RuleHereWhy::Action);
    }
    Ok((add, remove))
}

/// The Gmail filter that does what `rule` does, as Gmail matches, or why
/// the rule stays on this device. The filter has no id.
pub fn render(rule: &MailRule, context: &Context) -> std::result::Result<Value, RuleHereWhy> {
    if rule.account_id.is_none() {
        return Err(RuleHereWhy::AllAccounts);
    }
    let criteria = criteria(rule.match_all, &rule.conditions)?;
    let (add, remove) = labels(rule, context)?;
    let mut action = Map::new();
    if !add.is_empty() {
        action.insert("addLabelIds".into(), json!(add));
    }
    if !remove.is_empty() {
        action.insert("removeLabelIds".into(), json!(remove));
    }
    Ok(json!({ "criteria": criteria, "action": action }))
}

/// One term of a Gmail search as the templates write it, and the text after
/// it.
fn parse_term(text: &str) -> Option<(Term, &str)> {
    let quoted: [(&str, Make); 6] = [
        ("from:", Term::From),
        ("to:", Term::To),
        ("cc:", Term::Cc),
        ("subject:", Term::Subject),
        ("list:", Term::List),
        ("", Term::Body),
    ];
    for (prefix, make) in quoted {
        if let Some(rest) = text.strip_prefix(prefix)
            && let Some(rest) = rest.strip_prefix('"')
        {
            let end = rest.find('"')?;
            let value = &rest[..end];
            if value.is_empty() {
                return None;
            }
            return Some((make(value.to_owned()), &rest[end + 1..]));
        }
    }
    if let Some(rest) = text.strip_prefix("has:attachment") {
        return Some((Term::Attachment, rest));
    }
    for (prefix, larger) in [("larger:", true), ("smaller:", false)] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let digits = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let bytes = rest[..digits].parse::<i64>().ok()?;
            // Rules keep sizes in KB.
            if bytes % 1024 != 0 || bytes > MOST_BYTES {
                return None;
            }
            let term = if larger {
                Term::Larger(bytes)
            } else {
                Term::Smaller(bytes)
            };
            return Some((term, &rest[digits..]));
        }
    }
    None
}

/// The terms of a Gmail search as the templates write it, each with whether
/// it is negated, and whether all must hold. None for any other search.
fn parse_query(query: &str) -> Option<(bool, Vec<(Term, bool)>)> {
    let (match_all, mut rest) = match query.strip_prefix('{').and_then(|q| q.strip_suffix('}')) {
        Some(inner) => (false, inner),
        None => (true, query),
    };
    let mut terms = Vec::new();
    loop {
        let negate = match rest.strip_prefix('-') {
            Some(after) => {
                rest = after;
                true
            }
            None => false,
        };
        let (term, after) = parse_term(rest)?;
        terms.push((term, negate));
        if after.is_empty() {
            return Some((match_all, terms));
        }
        rest = after.strip_prefix(' ')?;
    }
}

/// The conditions of a filter's `criteria`, and whether all must hold, or
/// why rules can't test them so.
fn parse_criteria(
    criteria: &Map<String, Value>,
) -> std::result::Result<(bool, Vec<RuleCondition>), ReadOnlyWhy> {
    const KNOWN: [&str; 8] = [
        "from",
        "to",
        "subject",
        "hasAttachment",
        "size",
        "sizeComparison",
        "query",
        "negatedQuery",
    ];
    if criteria.keys().any(|key| !KNOWN.contains(&key.as_str())) {
        return Err(ReadOnlyWhy::Condition);
    }
    let text = |key: &str| {
        criteria
            .get(key)
            .map(|value| value.as_str().ok_or(ReadOnlyWhy::Condition))
    };
    let mut conditions = Vec::new();
    let fields: [(&str, Make); 3] = [
        ("from", Term::From),
        ("to", Term::To),
        ("subject", Term::Subject),
    ];
    for (key, make) in fields {
        if let Some(value) = text(key) {
            let value = value?;
            if !plain(value) {
                return Err(ReadOnlyWhy::Search);
            }
            conditions.push(make(value.to_owned()).condition(false));
        }
    }
    match criteria.get("hasAttachment") {
        None => {}
        Some(Value::Bool(true)) => conditions.push(Term::Attachment.condition(false)),
        Some(_) => return Err(ReadOnlyWhy::Condition),
    }
    if let Some(size) = criteria.get("size") {
        let bytes = size.as_i64().ok_or(ReadOnlyWhy::Condition)?;
        if bytes < 0 || bytes % 1024 != 0 {
            return Err(ReadOnlyWhy::Search);
        }
        let term = match text("sizeComparison").transpose()? {
            Some("larger") => Term::Larger(bytes),
            Some("smaller") => Term::Smaller(bytes),
            _ => return Err(ReadOnlyWhy::Condition),
        };
        conditions.push(term.condition(false));
    }
    let mut match_all = true;
    if let Some(query) = text("query") {
        let (all, terms) = parse_query(query?).ok_or(ReadOnlyWhy::Search)?;
        if !all {
            // Rules can't hold one condition and any of others.
            if !conditions.is_empty() {
                return Err(ReadOnlyWhy::Combined);
            }
            match_all = false;
        }
        conditions.extend(terms.iter().map(|(term, negate)| term.condition(*negate)));
    }
    if let Some(negated) = text("negatedQuery") {
        let (_, terms) = parse_query(negated?).ok_or(ReadOnlyWhy::Search)?;
        let [(term, false)] = terms.as_slice() else {
            return Err(ReadOnlyWhy::Search);
        };
        if !match_all {
            return Err(ReadOnlyWhy::Combined);
        }
        conditions.push(term.condition(true));
    }
    if conditions.is_empty() {
        return Err(ReadOnlyWhy::NoConditions);
    }
    Ok((match_all, conditions))
}

/// The actions of a filter's `action`, or why rules can't do them.
fn parse_actions(
    action: &Map<String, Value>,
    context: &Context,
) -> std::result::Result<Vec<RuleAction>, ReadOnlyWhy> {
    if action.contains_key("forward") {
        return Err(ReadOnlyWhy::Forward);
    }
    if action
        .keys()
        .any(|key| key != "addLabelIds" && key != "removeLabelIds")
    {
        return Err(ReadOnlyWhy::Action);
    }
    let list = |key: &str| -> Vec<&str> {
        action
            .get(key)
            .and_then(Value::as_array)
            .map(|labels| labels.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    };
    let add = list("addLabelIds");
    let remove = list("removeLabelIds");
    for label in add.iter().chain(&remove) {
        if *label == "IMPORTANT" {
            return Err(ReadOnlyWhy::Importance);
        }
        if label.starts_with("CATEGORY_") {
            return Err(ReadOnlyWhy::Categories);
        }
    }
    // As "Never send it to Spam", or taking off labels that rules don't
    // take off.
    if remove
        .iter()
        .any(|label| !matches!(*label, "INBOX" | "UNREAD"))
    {
        return Err(ReadOnlyWhy::Action);
    }
    let mut user = None;
    for label in &add {
        match *label {
            "STARRED" | "TRASH" => {}
            id => match context.labels.iter().find(|user| user.id == id) {
                Some(found) => {
                    if user.replace(found).is_some() {
                        return Err(ReadOnlyWhy::Action);
                    }
                }
                None if id.starts_with("Label_") => return Err(ReadOnlyWhy::Missing),
                // Gmail's own labels, such as SPAM or UNREAD.
                None => return Err(ReadOnlyWhy::Action),
            },
        }
    }
    let mut actions = Vec::new();
    let mut archive = remove.contains(&"INBOX");
    if let Some(user) = user {
        match (archive, user.folder, user.label) {
            (true, Some(folder), _) => {
                actions.push(RuleAction::Move { folder });
                archive = false;
            }
            (_, _, Some(label)) => actions.push(RuleAction::Label { label }),
            // A folder here, which mail would stay in the Inbox beside.
            (false, Some(_), None) => return Err(ReadOnlyWhy::Action),
            (_, None, None) => return Err(ReadOnlyWhy::Missing),
        }
    }
    if archive {
        actions.push(RuleAction::Archive);
    }
    if add.contains(&"TRASH") {
        actions.push(RuleAction::Trash);
    }
    if remove.contains(&"UNREAD") {
        actions.push(RuleAction::MarkRead);
    }
    if add.contains(&"STARRED") {
        actions.push(RuleAction::Star);
    }
    // A rule files mail away once.
    if actions.is_empty()
        || actions
            .iter()
            .filter(|action| crate::rules::files_away(action))
            .count()
            > 1
    {
        return Err(ReadOnlyWhy::Action);
    }
    Ok(actions)
}

/// The fields of `value`, an object, that hold something.
fn filled(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter(|(_, value)| match value {
                    Value::Null => false,
                    Value::String(text) => !text.is_empty(),
                    Value::Array(items) => !items.is_empty(),
                    Value::Object(fields) => !fields.is_empty(),
                    _ => true,
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// A filter as the app compares it: what it does and when, without its id
/// and what changes nothing for mail. Criteria that rules can test are in
/// the form the app writes, which means the same: `from:"a"` in the search
/// is the field `from`, and a `negatedQuery` of one term goes in the
/// search. Other criteria stay as they are.
pub fn canonical(filter: &Value) -> Value {
    let mut criteria = filled(filter.get("criteria"));
    criteria.remove("excludeChats");
    if criteria.get("hasAttachment") == Some(&Value::Bool(false)) {
        criteria.remove("hasAttachment");
    }
    if !criteria.contains_key("size") {
        criteria.remove("sizeComparison");
    }
    if let Ok((match_all, conditions)) = parse_criteria(&criteria)
        && let Ok(written) = self::criteria(match_all, &conditions)
    {
        criteria = written;
    }
    let mut action = filled(filter.get("action"));
    for key in ["addLabelIds", "removeLabelIds"] {
        if let Some(Value::Array(labels)) = action.get_mut(key) {
            labels.sort_by_key(Value::to_string);
            labels.dedup();
        }
    }
    sorted(&json!({ "criteria": criteria, "action": action }))
}

/// Why a filter that renders as `why` stays on Gmail as it is.
fn read_only(why: RuleHereWhy) -> ReadOnlyWhy {
    match why {
        RuleHereWhy::Folder | RuleHereWhy::Label => ReadOnlyWhy::Missing,
        RuleHereWhy::Action | RuleHereWhy::Labels => ReadOnlyWhy::Action,
        RuleHereWhy::Combined => ReadOnlyWhy::Combined,
        _ => ReadOnlyWhy::Search,
    }
}

/// `filter`, as Gmail lists it, as a rule of the context's account, or why
/// it stays on Gmail as it is. It becomes a rule only when the rule renders
/// back to the same canonical filter.
pub fn parse(filter: &Value, context: &Context) -> std::result::Result<MailRule, ReadOnlyWhy> {
    let canonical = canonical(filter);
    let empty = Map::new();
    let actions = parse_actions(canonical["action"].as_object().unwrap_or(&empty), context)?;
    let (match_all, conditions) =
        parse_criteria(canonical["criteria"].as_object().unwrap_or(&empty))?;
    let mut rule = MailRule {
        id: 0,
        account_id: Some(context.account_id),
        name: String::new(),
        enabled: true,
        match_all,
        conditions,
        actions,
        stop: false,
    };
    rule.name = name(&rule);
    match render(&rule, context) {
        Ok(rendered) if self::canonical(&rendered) == canonical => Ok(rule),
        Ok(_) => Err(ReadOnlyWhy::Search),
        Err(why) => Err(read_only(why)),
    }
}

/// A number of KB with its thousands apart, as "5,120".
fn grouped(kb: &str) -> String {
    let digits = kb.trim();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return digits.to_owned();
    }
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A name for a rule that comes from a Gmail filter, which has none: from
/// its first condition, as "From billing@shop.example".
pub fn name(rule: &MailRule) -> String {
    let Some(first) = rule.conditions.first() else {
        return "Gmail filter".into();
    };
    let value = first.value.trim();
    let named = match first.field {
        RuleField::From => format!("From {value}"),
        RuleField::To | RuleField::ToOrCc => format!("To {value}"),
        RuleField::Cc => format!("Cc {value}"),
        RuleField::Subject => format!("Subject “{value}”"),
        RuleField::MailingList => format!("List {value}"),
        RuleField::Body => format!("Text “{value}”"),
        RuleField::Header => format!("{} {value}", first.header),
        RuleField::Attachments => "With attachments".into(),
        RuleField::Size if first.op == RuleOp::Under => format!("Size under {} KB", grouped(value)),
        RuleField::Size => format!("Size over {} KB", grouped(value)),
    };
    if first.negate {
        let mut chars = named.chars();
        let first_char = chars
            .next()
            .map(|c| c.to_lowercase().to_string())
            .unwrap_or_default();
        format!("Not {first_char}{}", chars.as_str())
    } else {
        named
    }
}

/// What the editor tells under `condition` of a rule that syncs with
/// Gmail, where Gmail matches a little differently. A comparison that
/// Gmail can't do gets no note, as the rule then runs only on this device.
/// The editor does not give the value, thus "is" on To or Cc keeps the Bcc
/// note: it syncs for a whole address, the usual value.
pub fn note(condition: &RuleCondition) -> Option<SyncNote> {
    match (condition.field, condition.op) {
        (_, RuleOp::Matches | RuleOp::StartsWith | RuleOp::EndsWith) => None,
        (RuleField::From | RuleField::Cc, RuleOp::Is) => None,
        (RuleField::ToOrCc, _) => Some(SyncNote::Bcc),
        (_, RuleOp::Is) => None,
        (RuleField::From | RuleField::Cc | RuleField::Subject, _) => Some(SyncNote::Words),
        (RuleField::Body, _) => Some(SyncNote::WholeMessage),
        (RuleField::Attachments, _) => Some(SyncNote::Attachments),
        _ => None,
    }
}

/// What the editor tells about `rule`, which syncs with Gmail, beside the
/// notes of its conditions.
pub fn notes(rule: &MailRule) -> Vec<SyncNote> {
    let mut notes = vec![SyncNote::Name];
    if rule.stop {
        notes.push(SyncNote::Stop);
    }
    notes
}

/// The digest of the fields of `rule` that sync with Gmail.
pub fn digest(rule: &MailRule) -> String {
    super::digest(&json!({
        "matchAll": rule.match_all,
        "conditions": rule.conditions,
        "actions": super::synced_actions(rule),
    }))
}

/// The parts of `rule` that Gmail can't keep.
pub fn local(rule: &MailRule) -> Local {
    Local {
        name: Some(rule.name.clone()),
        tabs: super::tabs(rule),
        stop: Some(rule.stop),
        enabled: Some(rule.enabled),
    }
}

#[cfg(test)]
#[path = "gmail_tests.rs"]
mod tests;
