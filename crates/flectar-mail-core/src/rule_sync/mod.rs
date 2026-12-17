//! The two-way sync of rules with Gmail filters and Outlook rules (#238).
//! One rule syncs with exactly one server item. This part holds the mapping
//! both ways and the state that the sync keeps between passes. Nothing calls
//! it yet.
//!
//! The mapping keeps one rule for the round trip: a server item becomes a
//! rule only when the rule renders back to the same canonical item. Thus an
//! edit in the app never changes an item that the app can't read.

pub mod gmail;
pub mod outlook;
pub mod state;

use crate::models::{MailRule, RuleAction};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Tells `value` from any other, its key order aside.
fn digest(value: &Value) -> String {
    let json = crate::server_rules::canonical(value).to_string();
    Sha256::digest(json.as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The tabs of `rule`'s Show in actions, which stay on this device.
fn tabs(rule: &MailRule) -> Vec<String> {
    rule.actions
        .iter()
        .filter_map(|action| match action {
            RuleAction::ShowIn { tab } => Some(tab.clone()),
            _ => None,
        })
        .collect()
}

/// `rule`'s actions that the server can keep: all but Show in.
fn synced_actions(rule: &MailRule) -> Vec<&RuleAction> {
    rule.actions
        .iter()
        .filter(|action| !matches!(action, RuleAction::ShowIn { .. }))
        .collect()
}
