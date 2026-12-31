//! What the rule editor offers (#238): the fields, comparisons and actions
//! in its order, and the folders and labels a rule's account can use.

use crate::MailboxRole;
use crate::folder_roles::folder_name;
use crate::mail_scope::label_role;
use flectar_mail_core::models::{
    Account, FolderInfo, Label, MailProtocol, MailRule, Provider, ReadOnlyWhy, RuleAction,
    RuleCondition, RuleField, RuleHereWhy, RuleOp, ServerRules, ServerRulesState, SyncNote,
};
use flectar_mail_core::rule_sync::state::SyncProvider;
use flectar_mail_core::rule_sync::view::{SyncPlace, SyncView};
use flectar_mail_core::rule_sync::{SyncEvent, gmail, outlook};

/// What a category the rule editor offers is called.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum TabName {
    /// By the name the window gives the role in its language: Important,
    /// Other, and the automatic categories that still have the names the app
    /// gave them.
    Role(MailboxRole),
    /// By the name its label was given.
    Text(String),
}

/// The fields the editor lists, in its order. Those that need the whole
/// message come last.
pub(crate) const FIELDS: [RuleField; 10] = [
    RuleField::From,
    RuleField::To,
    RuleField::Cc,
    RuleField::ToOrCc,
    RuleField::Subject,
    RuleField::MailingList,
    RuleField::Size,
    RuleField::Header,
    RuleField::Body,
    RuleField::Attachments,
];

/// How text compares, in the editor's order: the comparison and whether it
/// is turned around, as "doesn't contain".
pub(super) const TEXT_OPS: [(RuleOp, bool); 8] = [
    (RuleOp::Contains, false),
    (RuleOp::Contains, true),
    (RuleOp::Is, false),
    (RuleOp::Is, true),
    (RuleOp::StartsWith, false),
    (RuleOp::EndsWith, false),
    (RuleOp::Matches, false),
    (RuleOp::Matches, true),
];

/// How `field` compares, in the editor's order.
pub(crate) fn ops(field: RuleField) -> Vec<(RuleOp, bool)> {
    match field {
        RuleField::Size => vec![(RuleOp::Over, false), (RuleOp::Under, false)],
        RuleField::MailingList | RuleField::Header => {
            [(RuleOp::Exists, false), (RuleOp::Exists, true)]
                .into_iter()
                .chain(TEXT_OPS)
                .collect()
        }
        RuleField::Body => vec![
            (RuleOp::Contains, false),
            (RuleOp::Contains, true),
            (RuleOp::Matches, false),
            (RuleOp::Matches, true),
        ],
        RuleField::Attachments => vec![(RuleOp::Exists, false), (RuleOp::Exists, true)],
        _ => TEXT_OPS.to_vec(),
    }
}

/// The actions the editor lists, in its order. Copying is last: only an
/// account that keeps a message in several folders offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Move,
    Label,
    MarkRead,
    Star,
    Archive,
    Trash,
    Junk,
    ShowIn,
    Copy,
}

pub(super) const KINDS: [Kind; 9] = [
    Kind::Move,
    Kind::Label,
    Kind::MarkRead,
    Kind::Star,
    Kind::Archive,
    Kind::Trash,
    Kind::Junk,
    Kind::ShowIn,
    Kind::Copy,
];

pub(super) fn kind_of(action: &RuleAction) -> Kind {
    match action {
        RuleAction::Move { .. } => Kind::Move,
        RuleAction::Copy { .. } => Kind::Copy,
        RuleAction::Label { .. } => Kind::Label,
        RuleAction::MarkRead => Kind::MarkRead,
        RuleAction::Star => Kind::Star,
        RuleAction::Archive => Kind::Archive,
        RuleAction::Trash => Kind::Trash,
        RuleAction::Junk => Kind::Junk,
        RuleAction::ShowIn { .. } => Kind::ShowIn,
    }
}

pub(super) fn index_of<T: PartialEq>(items: &[T], item: &T) -> i32 {
    items
        .iter()
        .position(|candidate| candidate == item)
        .map_or(0, |index| i32::try_from(index).unwrap_or(0))
}

/// What the editor offers to choose from.
#[derive(Default)]
pub(super) struct Choices {
    /// The accounts that receive mail, after "All accounts".
    pub(super) accounts: Vec<Account>,
    pub(super) folders: Vec<FolderInfo>,
    pub(super) labels: Vec<Label>,
}

impl Choices {
    /// The account the editor's account choice `index` names.
    pub(super) fn account(&self, index: i32) -> Option<&Account> {
        usize::try_from(index)
            .ok()
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| self.accounts.get(index))
    }

    /// The folders a rule for `account` moves mail into, by their place:
    /// those of the account's own, as "Projects / Clients". The Inbox of
    /// servers that keep every folder in it goes by its name in `inbox`.
    pub(super) fn folders(&self, account: Option<&Account>, inbox: &str) -> Vec<(i64, String)> {
        let Some(account) = account else {
            return Vec::new();
        };
        let mut folders = self
            .folders
            .iter()
            .filter(|folder| {
                folder.account_id == account.id && folder.selectable && folder.role.is_none()
            })
            .map(|folder| (folder.id, folder_name(&folder.names(), inbox)))
            .collect::<Vec<_>>();
        folders.sort_by_key(|(_, place)| place.to_lowercase());
        folders
    }

    /// The Inbox's categories a rule can show mail in, by key, with their
    /// names: Important and Other come first, and the app names them, as it
    /// names the automatic categories that keep their built-in names.
    pub(super) fn tabs(&self) -> Vec<(String, TabName)> {
        let mut tabs = vec![
            (
                "important".to_owned(),
                TabName::Role(MailboxRole::Important),
            ),
            ("other".to_owned(), TabName::Role(MailboxRole::Other)),
        ];
        tabs.extend(
            self.labels
                .iter()
                .filter(|label| label.is_auto)
                .map(|label| {
                    let name = match label_role(label) {
                        MailboxRole::None => TabName::Text(label.name.clone()),
                        role => TabName::Role(role),
                    };
                    (format!("label:{}", label.id), name)
                }),
        );
        tabs
    }

    /// The labels a rule for `account` can add: the account's own and those
    /// of this device, or only this device's for every account.
    pub(super) fn labels(&self, account: Option<&Account>) -> Vec<(i64, String)> {
        self.labels
            .iter()
            .filter(|label| {
                !label.is_auto
                    && label
                        .owner_account_id
                        .is_none_or(|owner| account.is_some_and(|account| account.id == owner))
            })
            .map(|label| (label.id, label.name.clone()))
            .collect()
    }
}

/// The days Trash and Junk keep mail, as the cleanup choices list them. 0
/// keeps it for ever.
pub(super) const CLEANUP_DAYS: [u32; 6] = [0, 7, 14, 30, 60, 90];

/// The cleanup choice for `days`: its own, or the longest shorter one for a
/// count the choices don't list, such as one a backup brought.
pub(super) fn cleanup_choice(days: u32) -> i32 {
    let index = CLEANUP_DAYS
        .iter()
        .rposition(|choice| *choice <= days)
        .unwrap_or(0);
    i32::try_from(index).unwrap_or_default()
}

/// Whether the folders and labels `rule` files into are still there.
pub(super) fn targets_exist(rule: &MailRule, folders: &[FolderInfo], labels: &[Label]) -> bool {
    rule.actions.iter().all(|action| match action {
        RuleAction::Move { folder } | RuleAction::Copy { folder } => {
            folders.iter().any(|candidate| candidate.id == *folder)
        }
        RuleAction::Label { label } => labels.iter().any(|candidate| candidate.id == *label),
        RuleAction::ShowIn { tab } => tab.strip_prefix("label:").is_none_or(|id| {
            labels
                .iter()
                .any(|candidate| candidate.is_auto && id.parse() == Ok(candidate.id))
        }),
        _ => true,
    })
}

/// Where `rule` runs, as the list and the editor tell: "server" when the
/// servers of all its accounts run it, "some" for some of them, or "app"
/// while Flectar Mail is open, with why. Empty when no server of its
/// accounts runs rules, or the rule is off.
pub(super) fn place(
    rule: &MailRule,
    accounts: &[Account],
    servers: &[ServerRules],
) -> (&'static str, &'static str) {
    if !rule.enabled {
        return ("", "");
    }
    let ids = match rule.account_id {
        Some(id) => vec![id],
        None => accounts
            .iter()
            .filter(|account| account.mail_protocol != MailProtocol::Local)
            .map(|account| account.id)
            .collect(),
    };
    let checked = ids
        .iter()
        .filter_map(|id| servers.iter().find(|server| server.account_id == *id))
        .filter(|server| server.state != ServerRulesState::Unavailable)
        .collect::<Vec<_>>();
    if checked.is_empty() {
        return ("", "");
    }
    let on = checked
        .iter()
        .filter(|server| server.on_server.contains(&rule.id))
        .count();
    if on == ids.len() {
        return ("server", "");
    }
    if on > 0 {
        return ("some", "");
    }
    let why = checked
        .iter()
        .find_map(|server| server.here.iter().find(|here| here.rule_id == rule.id))
        .map_or("", |here| why_name(here.why));
    ("app", why)
}

/// The name of `why` for the editor's `place-why`.
fn why_name(why: RuleHereWhy) -> &'static str {
    match why {
        RuleHereWhy::Pattern => "pattern",
        RuleHereWhy::Attachments => "attachments",
        RuleHereWhy::Case => "case",
        RuleHereWhy::Name => "name",
        RuleHereWhy::Folder => "folder",
        RuleHereWhy::Label => "label",
        RuleHereWhy::Unsupported => "unsupported",
        RuleHereWhy::After => "after",
        RuleHereWhy::Text => "text",
        RuleHereWhy::Address => "address",
        RuleHereWhy::Combined => "combined",
        RuleHereWhy::Size => "size",
        RuleHereWhy::Order => "order",
        // The reasons of the sync with Gmail and Outlook.
        RuleHereWhy::Field => "field",
        RuleHereWhy::Compare => "compare",
        RuleHereWhy::Quote => "quote",
        RuleHereWhy::Action => "action",
        RuleHereWhy::Labels => "labels",
        RuleHereWhy::AllAccounts => "all-accounts",
        RuleHereWhy::Twin => "twin",
        RuleHereWhy::Limit => "limit",
    }
}

/// The name of `provider` for the page: "gmail" or "outlook".
pub(super) fn provider_name(provider: SyncProvider) -> &'static str {
    match provider {
        SyncProvider::Gmail => "gmail",
        SyncProvider::Outlook => "outlook",
    }
}

/// Where `rule` runs, as the list and the editor tell, also for an account
/// that syncs its rules with Gmail or Outlook (`syncs`): the place, why it
/// runs on this device, and the server that the rule's account syncs with,
/// if it does. A rule of all accounts tells how to sync it ("all-gmail" or
/// "all-outlook"). Empty for a rule that is off.
pub(super) fn where_runs(
    rule: &MailRule,
    accounts: &[Account],
    servers: &[ServerRules],
    syncs: &[SyncView],
) -> (&'static str, &'static str, &'static str) {
    if !rule.enabled {
        return ("", "", "");
    }
    let view = syncs
        .iter()
        .find(|view| Some(view.account_id) == rule.account_id);
    if let Some(view) = view
        && let Some(found) = view.rules.iter().find(|found| found.rule_id == rule.id)
    {
        let provider = provider_name(view.provider);
        return match found.place {
            SyncPlace::Synced => (provider, "", provider),
            SyncPlace::Changed | SyncPlace::New => ("waiting", "", provider),
            SyncPlace::Here(why) => ("app", why_name(why), provider),
        };
    }
    match place(rule, accounts, servers) {
        (place, "all-accounts") => {
            let all = match syncs.first().map(|view| view.provider) {
                Some(SyncProvider::Outlook) => "all-outlook",
                _ => "all-gmail",
            };
            (place, all, "")
        }
        (place, why) => (place, why, ""),
    }
}

/// Whether the server of `view` has rule `id`, as it is or as it was before
/// a change here.
fn on_server(view: &SyncView, id: i64) -> bool {
    view.rules
        .iter()
        .any(|found| found.rule_id == id && found.place.on_server())
}

/// The server that has rule `id`, so that turning the rule off or deleting
/// it also goes there: "gmail", "outlook", or "" for none.
pub(super) fn server_of(id: i64, syncs: &[SyncView]) -> &'static str {
    syncs
        .iter()
        .find(|view| on_server(view, id))
        .map_or("", |view| provider_name(view.provider))
}

/// What the editor tells under each condition of a rule that syncs with
/// `provider`, by the condition's field and comparison, as the editor lists
/// them.
pub(super) fn condition_notes(provider: SyncProvider) -> Vec<Vec<&'static str>> {
    FIELDS
        .iter()
        .map(|field| {
            ops(*field)
                .into_iter()
                .map(|(op, negate)| {
                    // A value that the server can test. "is" on an address
                    // syncs only for a whole address.
                    let value = match field {
                        RuleField::Size => "1",
                        _ => "ana@example.com",
                    };
                    let condition = RuleCondition {
                        field: *field,
                        header: String::new(),
                        op,
                        value: value.into(),
                        negate,
                    };
                    let note = match provider {
                        SyncProvider::Gmail => gmail::note(&condition),
                        SyncProvider::Outlook => outlook::note(&condition),
                    };
                    note.map_or("", note_name)
                })
                .collect()
        })
        .collect()
}

/// The name of `note` for the editor. The notes about the whole rule show
/// by their own conditions.
fn note_name(note: SyncNote) -> &'static str {
    match note {
        SyncNote::Words => "words",
        SyncNote::Bcc => "bcc",
        SyncNote::WholeMessage => "whole-message",
        SyncNote::Attachments => "attachments",
        SyncNote::Size => "size",
        SyncNote::Differently => "differently",
        SyncNote::Name | SyncNote::Stop | SyncNote::AfterMove => "",
    }
}

/// The name of `why` for Details.
pub(super) fn read_only_name(why: ReadOnlyWhy) -> &'static str {
    match why {
        ReadOnlyWhy::Forward => "forward",
        ReadOnlyWhy::DeleteForGood => "delete-for-good",
        ReadOnlyWhy::Categories => "categories",
        ReadOnlyWhy::Importance => "importance",
        ReadOnlyWhy::Action => "action",
        ReadOnlyWhy::Condition => "condition",
        ReadOnlyWhy::NoConditions => "no-conditions",
        ReadOnlyWhy::Combined => "combined",
        ReadOnlyWhy::Missing => "missing",
        ReadOnlyWhy::Search => "search",
        ReadOnlyWhy::Locked => "locked",
        ReadOnlyWhy::Error => "error",
    }
}

/// Where the server items of `syncs` that rules can't express go among
/// `rules`: as (place, view, item), the item goes before the rule at that
/// place in `rules`, or after them all at `rules.len()`. Outlook runs its
/// rules in order, so its items keep their place among the account's rules
/// that it has. Gmail runs every filter, so its items go at the end.
pub(super) fn locked_places(rules: &[MailRule], syncs: &[SyncView]) -> Vec<(usize, usize, usize)> {
    let mut places = Vec::new();
    for (index, view) in syncs.iter().enumerate() {
        // The account's rules that Outlook has, by their place in `rules`.
        let there = rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| on_server(view, rule.id))
            .map(|(at, _)| at)
            .collect::<Vec<_>>();
        for (item, found) in view.read_only.iter().enumerate() {
            let place = match found.rules_before {
                None => rules.len(),
                Some(before) => match there.get(before) {
                    Some(at) => *at,
                    None => there.last().map_or(rules.len(), |last| last + 1),
                },
            };
            places.push((place, index, item));
        }
    }
    // Stable: the items of one place keep the server's order.
    places.sort_by_key(|(place, _, _)| *place);
    places
}

/// What a change of the sync says: its kind for the page, the rule's name,
/// and for a first sync the rules from the server, from this device, and
/// the same on both.
pub(super) fn event_parts(event: Option<&SyncEvent>) -> (&'static str, String, [usize; 3]) {
    let Some(event) = event else {
        return ("", String::new(), [0; 3]);
    };
    match event {
        SyncEvent::Changed { name } => ("changed", name.clone(), [0; 3]),
        SyncEvent::Deleted { name } => ("deleted", name.clone(), [0; 3]),
        SyncEvent::Added { name } => ("added", name.clone(), [0; 3]),
        SyncEvent::LocalNewer { name } => ("local-newer", name.clone(), [0; 3]),
        SyncEvent::ServerNewer { name } => ("server-newer", name.clone(), [0; 3]),
        SyncEvent::KeptHere { name } => ("kept-here", name.clone(), [0; 3]),
        SyncEvent::ChangedThenDeleted { name } => ("changed-then-deleted", name.clone(), [0; 3]),
        SyncEvent::NowReadOnly { name, .. } => ("now-read-only", name.clone(), [0; 3]),
        SyncEvent::Removed { name, .. } => ("removed", name.clone(), [0; 3]),
        SyncEvent::Merged {
            from_server,
            from_device,
            same,
            ..
        } => ("merged", String::new(), [*from_server, *from_device, *same]),
        SyncEvent::Reordered { .. } => ("reordered", String::new(), [0; 3]),
        SyncEvent::OrderLocalNewer { .. } => ("order-local-newer", String::new(), [0; 3]),
        SyncEvent::MoveRefused { name } => ("move-refused", name.clone(), [0; 3]),
    }
}

/// What an account's server needs before it runs the rules, as its notice
/// tells.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Notice {
    pub(super) account_id: i64,
    pub(super) account: String,
    /// As `RulesNotice.kind` says.
    pub(super) kind: &'static str,
    pub(super) detail: String,
    pub(super) has_rules: bool,
}

/// The notices for the servers that need the user before they run the
/// rules, in the order of `accounts`. An account in `syncs` syncs its rules
/// with Gmail or Outlook, and asks for the permission of the sync.
pub(super) fn notices(
    accounts: &[Account],
    servers: &[ServerRules],
    rules: &[MailRule],
    syncs: &[SyncView],
) -> Vec<Notice> {
    accounts
        .iter()
        .filter_map(|account| {
            let server = servers
                .iter()
                .find(|server| server.account_id == account.id)?;
            // Who asks for the permission, and whose filters or rules
            // they are.
            let who = match account.provider {
                Provider::Gmail => "google",
                _ => "microsoft",
            }
            .to_owned();
            let syncs = syncs.iter().any(|view| view.account_id == account.id);
            let (kind, detail) = match &server.state {
                ServerRulesState::RunBefore(theirs) => ("run-before", theirs.clone()),
                ServerRulesState::Others => ("others", String::new()),
                ServerRulesState::Edited => ("edited", String::new()),
                ServerRulesState::Allow if syncs => ("sync-allow", who),
                ServerRulesState::Allow => ("allow", who),
                // Another device can sync these rules, and change what this
                // device put there.
                ServerRulesState::Changed => ("changed", who),
                // Whose filters file mail away.
                ServerRulesState::Alongside => ("alongside", who),
                // As the notice's second sentence.
                ServerRulesState::Failed(why) if why.ends_with(['.', '!', '?']) => {
                    ("failed", why.clone())
                }
                ServerRulesState::Failed(why) => ("failed", format!("{why}.")),
                ServerRulesState::Runs | ServerRulesState::Unavailable => return None,
            };
            Some(Notice {
                account_id: account.id,
                account: account.email.clone(),
                kind,
                detail,
                has_rules: rules
                    .iter()
                    .any(|rule| rule.enabled && rule.account_id.is_none_or(|id| id == account.id)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flectar_mail_core::models::RuleHere;

    fn account(id: i64, mail_protocol: MailProtocol) -> Account {
        Account {
            id,
            email: format!("{id}@test.dev"),
            display_name: None,
            name: None,
            avatar_url: None,
            provider: flectar_mail_core::models::Provider::Generic,
            auth_kind: flectar_mail_core::models::AuthKind::Password,
            mail_protocol,
            sync_state: String::new(),
            sync_error: None,
            sync_retry_at: None,
            can_create_top_level_mailbox: true,
            server_keeps_mail_days: None,
            caught_up_at: None,
            shared: false,
            read_only: false,
        }
    }

    fn mail_rule(id: i64, account_id: Option<i64>) -> MailRule {
        MailRule {
            id,
            account_id,
            name: format!("Rule {id}"),
            enabled: true,
            match_all: true,
            conditions: vec![],
            actions: vec![RuleAction::MarkRead],
            stop: false,
        }
    }

    fn server(
        account_id: i64,
        state: ServerRulesState,
        on_server: &[i64],
        here: &[(i64, RuleHereWhy)],
    ) -> ServerRules {
        ServerRules {
            account_id,
            state,
            on_server: on_server.to_vec(),
            here: here
                .iter()
                .map(|(rule_id, why)| RuleHere {
                    rule_id: *rule_id,
                    why: *why,
                })
                .collect(),
            checked_at: 0,
        }
    }

    #[test]
    fn rules_tell_where_they_run() {
        let accounts = [
            account(1, MailProtocol::Imap),
            account(2, MailProtocol::Jmap),
            account(3, MailProtocol::Local),
        ];
        let servers = [
            server(
                1,
                ServerRulesState::Runs,
                &[10, 11],
                &[(12, RuleHereWhy::Pattern)],
            ),
            server(
                2,
                ServerRulesState::Runs,
                &[11],
                &[(10, RuleHereWhy::After)],
            ),
        ];
        assert_eq!(
            place(&mail_rule(10, Some(1)), &accounts, &servers),
            ("server", "")
        );
        assert_eq!(
            place(&mail_rule(12, Some(1)), &accounts, &servers),
            ("app", "pattern")
        );
        // For every account that receives mail.
        assert_eq!(
            place(&mail_rule(11, None), &accounts, &servers),
            ("server", "")
        );
        assert_eq!(
            place(&mail_rule(10, None), &accounts, &servers),
            ("some", "")
        );
        // A server that can't run rules leaves nothing to tell.
        let unavailable = [server(1, ServerRulesState::Unavailable, &[], &[])];
        assert_eq!(
            place(&mail_rule(10, Some(1)), &accounts, &unavailable),
            ("", "")
        );
        assert_eq!(place(&mail_rule(10, Some(1)), &accounts, &[]), ("", ""));
        // Nor does a rule that is off.
        let off = MailRule {
            enabled: false,
            ..mail_rule(10, Some(1))
        };
        assert_eq!(place(&off, &accounts, &servers), ("", ""));
        // Waiting for the user, the rules run in the app.
        let waiting = [server(1, ServerRulesState::Others, &[], &[])];
        assert_eq!(
            place(&mail_rule(10, Some(1)), &accounts, &waiting),
            ("app", "")
        );
    }

    #[test]
    fn servers_that_need_the_user_get_a_notice() {
        let accounts = [
            account(1, MailProtocol::Imap),
            account(2, MailProtocol::Imap),
        ];
        let servers = [
            server(2, ServerRulesState::RunBefore("roundcube".into()), &[], &[]),
            server(1, ServerRulesState::Others, &[], &[]),
        ];
        let rules = [mail_rule(10, Some(2))];
        assert_eq!(
            notices(&accounts, &servers, &rules, &[]),
            [
                Notice {
                    account_id: 1,
                    account: "1@test.dev".into(),
                    kind: "others",
                    detail: String::new(),
                    has_rules: false,
                },
                Notice {
                    account_id: 2,
                    account: "2@test.dev".into(),
                    kind: "run-before",
                    detail: "roundcube".into(),
                    has_rules: true,
                },
            ]
        );
        let fine = [server(1, ServerRulesState::Runs, &[], &[])];
        assert!(notices(&accounts, &fine, &rules, &[]).is_empty());
        let failed = [server(
            1,
            ServerRulesState::Failed("No room".into()),
            &[],
            &[],
        )];
        assert_eq!(
            notices(&accounts, &failed, &rules, &[])[0].detail,
            "No room."
        );
    }

    #[test]
    fn gmail_and_outlook_ask_before_rules_run_there() {
        let gmail = Account {
            provider: flectar_mail_core::models::Provider::Gmail,
            mail_protocol: MailProtocol::Gmail,
            ..account(1, MailProtocol::Gmail)
        };
        let outlook = Account {
            provider: flectar_mail_core::models::Provider::Microsoft,
            ..account(2, MailProtocol::Imap)
        };
        let accounts = [gmail, outlook];
        let servers = [
            server(1, ServerRulesState::Allow, &[], &[]),
            server(2, ServerRulesState::Allow, &[], &[]),
        ];
        let rules = [mail_rule(10, Some(1))];
        let asked = notices(&accounts, &servers, &rules, &[])
            .into_iter()
            .map(|notice| (notice.kind, notice.detail, notice.has_rules))
            .collect::<Vec<_>>();
        assert_eq!(
            asked,
            [
                ("allow", "google".to_owned(), true),
                ("allow", "microsoft".to_owned(), false),
            ]
        );
        // Until then, the rules run here.
        assert_eq!(
            place(&mail_rule(10, Some(1)), &accounts, &servers),
            ("app", "")
        );
        let changed = [server(2, ServerRulesState::Changed, &[], &[])];
        assert_eq!(notices(&accounts, &changed, &rules, &[])[0].kind, "changed");
        // The notice tells the provider, for the sentence about another
        // device that syncs.
        assert_eq!(
            notices(&accounts, &changed, &rules, &[])[0].detail,
            "microsoft"
        );
        let alongside = [server(1, ServerRulesState::Alongside, &[], &[])];
        let asked = &notices(&accounts, &alongside, &rules, &[])[0];
        assert_eq!((asked.kind, asked.detail.as_str()), ("alongside", "google"));
        // Each reason has a name the editor tells.
        let reasons = [
            (RuleHereWhy::Text, "text"),
            (RuleHereWhy::Address, "address"),
            (RuleHereWhy::Combined, "combined"),
            (RuleHereWhy::Size, "size"),
            (RuleHereWhy::Order, "order"),
        ];
        for (why, name) in reasons {
            let servers = [server(1, ServerRulesState::Runs, &[], &[(10, why)])];
            assert_eq!(
                place(&mail_rule(10, Some(1)), &accounts, &servers),
                ("app", name)
            );
        }
    }

    #[test]
    fn an_account_that_syncs_asks_for_the_permission_of_the_sync() {
        let gmail = Account {
            provider: flectar_mail_core::models::Provider::Gmail,
            mail_protocol: MailProtocol::Gmail,
            ..account(1, MailProtocol::Gmail)
        };
        let outlook = Account {
            provider: flectar_mail_core::models::Provider::Microsoft,
            ..account(2, MailProtocol::Imap)
        };
        let accounts = [gmail, outlook];
        let servers = [
            server(1, ServerRulesState::Allow, &[], &[]),
            server(2, ServerRulesState::Allow, &[], &[]),
        ];
        let syncs = [SyncView {
            account_id: 2,
            provider: SyncProvider::Outlook,
            personal_microsoft: false,
            rules: Vec::new(),
            read_only: Vec::new(),
        }];
        let asked = notices(&accounts, &servers, &[], &syncs)
            .into_iter()
            .map(|notice| (notice.kind, notice.detail))
            .collect::<Vec<_>>();
        assert_eq!(
            asked,
            [
                ("allow", "google".to_owned()),
                ("sync-allow", "microsoft".to_owned()),
            ]
        );
    }

    #[test]
    fn cleanup_choices_show_the_days_set() {
        assert_eq!(cleanup_choice(0), 0);
        assert_eq!(cleanup_choice(30), 3);
        assert_eq!(cleanup_choice(90), 5);
        // Not listed: the longest shorter choice, or for ever.
        assert_eq!(cleanup_choice(45), 3);
        assert_eq!(cleanup_choice(3), 0);
        assert_eq!(cleanup_choice(400), 5);
        assert_eq!(
            CLEANUP_DAYS[usize::try_from(cleanup_choice(14)).unwrap()],
            14
        );
    }

    #[test]
    fn every_field_lists_comparisons_its_rules_can_save() {
        for field in FIELDS {
            for (op, _) in ops(field) {
                assert!(
                    flectar_mail_core::rules::op_fits(field, op),
                    "{field:?} {op:?}"
                );
            }
        }
        // The editor's order is the core's: a rule reopens as it was saved.
        assert_eq!(
            index_of(&ops(RuleField::MailingList), &(RuleOp::Exists, true)),
            1
        );
        assert_eq!(
            index_of(&ops(RuleField::Subject), &(RuleOp::Matches, true)),
            7
        );
        assert_eq!(index_of(&KINDS, &Kind::ShowIn), 7);
        assert_eq!(index_of(&KINDS, &Kind::Copy), 8);
        // The Slint editor names fields and comparisons by these places.
        assert_eq!(index_of(&FIELDS, &RuleField::MailingList), 5);
        assert_eq!(index_of(&FIELDS, &RuleField::Size), 6);
        assert_eq!(index_of(&FIELDS, &RuleField::Header), 7);
        assert_eq!(index_of(&FIELDS, &RuleField::Body), 8);
        assert_eq!(index_of(&FIELDS, &RuleField::Attachments), 9);
        assert_eq!(
            index_of(&ops(RuleField::Body), &(RuleOp::Matches, false)),
            2
        );
    }

    /// A folder's name is its whole path, whichever way its server separates
    /// the names, and each of them shows once (#2075).
    #[test]
    fn a_folder_names_its_parents_once() {
        let folder = |id, parent_id, path: &str, delimiter: Option<&str>| FolderInfo {
            id,
            account_id: 1,
            parent_id,
            display_name: path.into(),
            is_jmap: false,
            path: path.into(),
            delimiter: delimiter.map(str::to_owned),
            role: None,
            selectable: true,
            can_create_children: true,
            can_rename: true,
            can_delete: true,
            mail_rights: Default::default(),
        };
        let places = |folders: Vec<FolderInfo>| {
            let choices = Choices {
                accounts: vec![account(1, MailProtocol::Imap)],
                folders,
                labels: vec![],
            };
            choices
                .folders(choices.account(1), "Bandeja")
                .into_iter()
                .map(|(_, place)| place)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            places(vec![
                folder(1, None, "Projects", Some(".")),
                folder(2, Some(1), "Projects.Clients", Some(".")),
                folder(3, Some(2), "Projects.Clients.In/Out", Some(".")),
            ]),
            [
                "Projects",
                "Projects / Clients",
                "Projects / Clients / In/Out"
            ]
        );
        // The Inbox by its name in the window, and a parent that isn't known.
        assert_eq!(
            places(vec![
                folder(1, None, "INBOX.Projects", Some(".")),
                folder(2, None, "Shared/v1.2", Some("/")),
            ]),
            ["Bandeja / Projects", "Shared / v1.2"]
        );
        // Names that are joined here, on JMAP and Exchange.
        let jmap = FolderInfo {
            is_jmap: true,
            ..folder(2, Some(1), "Projects / In/Out", Some("/"))
        };
        assert_eq!(places(vec![jmap]), ["Projects / In/Out"]);
        let exchange = folder(2, Some(1), "Projects / In/Out", Some(" / "));
        assert_eq!(places(vec![exchange]), ["Projects / In/Out"]);
    }

    #[test]
    fn folders_show_where_they_are_and_labels_whose_they_are() {
        let account = |id, mail_protocol| Account {
            id,
            email: format!("{id}@test.dev"),
            display_name: None,
            name: None,
            avatar_url: None,
            provider: flectar_mail_core::models::Provider::Generic,
            auth_kind: flectar_mail_core::models::AuthKind::Password,
            mail_protocol,
            sync_state: String::new(),
            sync_error: None,
            sync_retry_at: None,
            can_create_top_level_mailbox: true,
            server_keeps_mail_days: None,
            caught_up_at: None,
            shared: false,
            read_only: false,
        };
        let folder = |id, account_id, parent_id, name: &str, role: Option<&str>| FolderInfo {
            id,
            account_id,
            parent_id,
            display_name: name.into(),
            is_jmap: false,
            path: name.into(),
            delimiter: Some(".".into()),
            role: role.map(str::to_owned),
            selectable: true,
            can_create_children: true,
            can_rename: true,
            can_delete: true,
            mail_rights: Default::default(),
        };
        let label = |id, name: &str, owner: Option<i64>, is_auto| Label {
            id,
            name: name.into(),
            color: String::new(),
            keyword: String::new(),
            position: 0,
            owner_account_id: owner,
            is_auto,
            list_visibility: Default::default(),
        };
        // The categories the app seeds, whose keywords tell them apart.
        let category = |id, name: &str, keyword: &str| Label {
            keyword: keyword.into(),
            ..label(id, name, None, true)
        };
        let choices = Choices {
            accounts: vec![
                account(1, MailProtocol::Imap),
                account(2, MailProtocol::Jmap),
            ],
            folders: vec![
                folder(10, 1, None, "Inbox", Some("inbox")),
                folder(11, 1, None, "Projects", None),
                folder(12, 1, Some(11), "Projects.Clients", None),
                folder(13, 2, None, "Lists", None),
            ],
            labels: vec![
                label(1, "Mine", None, false),
                label(2, "Work", Some(1), false),
                label(3, "Other", Some(2), false),
                category(4, "News", "FlectarMailAutoNews"),
                category(5, "Marketing", "FlectarMailAutoMarketing"),
                // Given a name of its own, a category keeps it.
                category(6, "Offers", "FlectarMailAutoSocial"),
                // A name alone makes no category.
                label(7, "Pitch", None, true),
                // Neither does a manual label, whatever its keyword.
                Label {
                    keyword: "FlectarMailAutoPitch".into(),
                    ..label(8, "Pitch", None, false)
                },
            ],
        };
        assert!(choices.account(0).is_none());
        let first = choices.account(1);
        assert_eq!(
            choices.folders(first, "Inbox"),
            [
                (11, "Projects".to_owned()),
                (12, "Projects / Clients".to_owned())
            ]
        );
        assert!(choices.folders(None, "Inbox").is_empty());
        assert_eq!(
            choices.labels(first),
            [
                (1, "Mine".to_owned()),
                (2, "Work".to_owned()),
                (8, "Pitch".to_owned())
            ]
        );
        assert_eq!(
            choices.labels(None),
            [(1, "Mine".to_owned()), (8, "Pitch".to_owned())]
        );
        // Important and Other, then the automatic categories: named by the
        // app in its language while they have the names it gave them.
        assert_eq!(
            choices.tabs(),
            [
                (
                    "important".to_owned(),
                    TabName::Role(MailboxRole::Important)
                ),
                ("other".to_owned(), TabName::Role(MailboxRole::Other)),
                ("label:4".to_owned(), TabName::Role(MailboxRole::News)),
                ("label:5".to_owned(), TabName::Role(MailboxRole::Marketing)),
                ("label:6".to_owned(), TabName::Text("Offers".to_owned())),
                ("label:7".to_owned(), TabName::Text("Pitch".to_owned())),
            ]
        );
        let show_in = |tab: &str| MailRule {
            id: 1,
            account_id: None,
            name: "Tab".into(),
            enabled: true,
            match_all: true,
            conditions: vec![],
            actions: vec![RuleAction::ShowIn { tab: tab.into() }],
            stop: false,
        };
        assert!(targets_exist(
            &show_in("other"),
            &choices.folders,
            &choices.labels
        ));
        assert!(targets_exist(
            &show_in("label:4"),
            &choices.folders,
            &choices.labels
        ));
        // A category that is gone, or a label that isn't one.
        assert!(!targets_exist(
            &show_in("label:9"),
            &choices.folders,
            &choices.labels
        ));
        assert!(!targets_exist(
            &show_in("label:1"),
            &choices.folders,
            &choices.labels
        ));
    }

    fn view(
        account_id: i64,
        provider: SyncProvider,
        rules: &[(i64, SyncPlace)],
        read_only: &[Option<usize>],
    ) -> SyncView {
        SyncView {
            account_id,
            provider,
            personal_microsoft: false,
            rules: rules
                .iter()
                .map(
                    |(rule_id, place)| flectar_mail_core::rule_sync::view::SyncedRule {
                        rule_id: *rule_id,
                        place: *place,
                    },
                )
                .collect(),
            read_only: read_only
                .iter()
                .enumerate()
                .map(|(at, rules_before)| ReadOnlyItem {
                    server_id: format!("S{at}"),
                    name: String::new(),
                    why: ReadOnlyWhy::Forward,
                    rules_before: *rules_before,
                    lines: Vec::new(),
                })
                .collect(),
        }
    }

    use flectar_mail_core::rule_sync::view::ReadOnlyItem;

    #[test]
    fn rules_that_sync_tell_where_they_are() {
        let accounts = [
            account(1, MailProtocol::Gmail),
            account(2, MailProtocol::Imap),
        ];
        let syncs = [view(
            1,
            SyncProvider::Gmail,
            &[
                (10, SyncPlace::Synced),
                (11, SyncPlace::Changed),
                (12, SyncPlace::Here(RuleHereWhy::Twin)),
                (15, SyncPlace::New),
            ],
            &[],
        )];
        // Account 2 runs its rules on its server, as before.
        let servers = [
            server(
                1,
                ServerRulesState::Runs,
                &[10],
                &[(13, RuleHereWhy::AllAccounts)],
            ),
            server(2, ServerRulesState::Runs, &[14], &[]),
        ];
        let at = |rule: &MailRule| where_runs(rule, &accounts, &servers, &syncs);
        assert_eq!(at(&mail_rule(10, Some(1))), ("gmail", "", "gmail"));
        assert_eq!(at(&mail_rule(11, Some(1))), ("waiting", "", "gmail"));
        assert_eq!(at(&mail_rule(15, Some(1))), ("waiting", "", "gmail"));
        assert_eq!(at(&mail_rule(12, Some(1))), ("app", "twin", "gmail"));
        // Rules of accounts that don't sync are as before.
        assert_eq!(at(&mail_rule(14, Some(2))), ("server", "", ""));
        // A rule of all accounts tells how to sync it.
        assert_eq!(at(&mail_rule(13, None)), ("app", "all-gmail", ""));
        let off = MailRule {
            enabled: false,
            ..mail_rule(10, Some(1))
        };
        assert_eq!(at(&off), ("", "", ""));

        // Gmail has a rule that waits with a change, but not a new one.
        for (id, server) in [(10, "gmail"), (11, "gmail"), (12, ""), (14, ""), (15, "")] {
            assert_eq!(server_of(id, &syncs), server, "rule {id}");
        }
    }

    #[test]
    fn locked_items_keep_their_place_on_outlook_and_end_the_list_on_gmail() {
        let rules = [
            mail_rule(1, Some(1)),
            mail_rule(2, Some(2)),
            mail_rule(3, Some(1)),
            mail_rule(4, Some(1)),
        ];
        // Outlook runs: S0, rule 1, S1, rule 3, S2, S3. Rule 4 stays here.
        let outlook = view(
            1,
            SyncProvider::Outlook,
            &[
                (1, SyncPlace::Synced),
                (3, SyncPlace::Changed),
                (4, SyncPlace::Here(RuleHereWhy::Field)),
            ],
            &[Some(0), Some(1), Some(2), Some(2)],
        );
        let gmail = view(2, SyncProvider::Gmail, &[(2, SyncPlace::Synced)], &[None]);
        assert_eq!(
            locked_places(&rules, &[outlook, gmail]),
            [(0, 0, 0), (2, 0, 1), (3, 0, 2), (3, 0, 3), (4, 1, 0)]
        );
        // Outlook has rule 3, then S0. Rule 1 is new.
        let new = view(
            1,
            SyncProvider::Outlook,
            &[(1, SyncPlace::New), (3, SyncPlace::Synced)],
            &[Some(1)],
        );
        assert_eq!(locked_places(&rules, &[new]), [(3, 0, 0)]);
        // An account with no rule on the server puts its items at the end.
        let alone = view(1, SyncProvider::Outlook, &[], &[Some(0), Some(0)]);
        assert_eq!(locked_places(&rules, &[alone]), [(4, 0, 0), (4, 0, 1)]);
    }

    #[test]
    fn conditions_tell_how_the_server_matches() {
        let gmail = condition_notes(SyncProvider::Gmail);
        let outlook = condition_notes(SyncProvider::Outlook);
        let at = |notes: &[Vec<&'static str>], field: RuleField, op: (RuleOp, bool)| {
            let field_at = FIELDS.iter().position(|known| *known == field).unwrap();
            let op_at = ops(field).iter().position(|known| *known == op).unwrap();
            notes[field_at][op_at]
        };
        assert_eq!(gmail.len(), FIELDS.len());
        assert_eq!(
            at(&gmail, RuleField::From, (RuleOp::Contains, false)),
            "words"
        );
        assert_eq!(at(&gmail, RuleField::From, (RuleOp::Is, false)), "");
        assert_eq!(at(&gmail, RuleField::ToOrCc, (RuleOp::Is, false)), "bcc");
        assert_eq!(
            at(&gmail, RuleField::ToOrCc, (RuleOp::Contains, false)),
            "bcc"
        );
        assert_eq!(
            at(&gmail, RuleField::Body, (RuleOp::Contains, false)),
            "whole-message"
        );
        assert_eq!(
            at(&gmail, RuleField::Attachments, (RuleOp::Exists, false)),
            "attachments"
        );
        assert_eq!(
            at(&outlook, RuleField::Subject, (RuleOp::Contains, false)),
            "differently"
        );
        assert_eq!(at(&outlook, RuleField::Size, (RuleOp::Over, false)), "size");
        assert_eq!(at(&outlook, RuleField::From, (RuleOp::Is, false)), "");
        // The server can't run these comparisons, thus no note shows.
        for notes in [&gmail, &outlook] {
            assert_eq!(at(notes, RuleField::Subject, (RuleOp::Matches, false)), "");
            assert_eq!(
                at(notes, RuleField::Subject, (RuleOp::StartsWith, false)),
                ""
            );
            assert_eq!(at(notes, RuleField::From, (RuleOp::EndsWith, false)), "");
            assert_eq!(at(notes, RuleField::Subject, (RuleOp::Is, false)), "");
        }
    }

    #[test]
    fn changes_of_the_sync_tell_what_happened() {
        assert_eq!(
            event_parts(Some(&SyncEvent::Deleted {
                name: "Receipts".into()
            })),
            ("deleted", "Receipts".to_owned(), [0; 3])
        );
        assert_eq!(
            event_parts(Some(&SyncEvent::Merged {
                email: "ana@example.com".into(),
                from_server: 2,
                from_device: 1,
                same: 1,
            })),
            ("merged", String::new(), [2, 1, 1])
        );
        // The changes of Outlook's order.
        let email = || "ana@example.com".to_owned();
        assert_eq!(
            event_parts(Some(&SyncEvent::Reordered { email: email() })),
            ("reordered", String::new(), [0; 3])
        );
        assert_eq!(
            event_parts(Some(&SyncEvent::OrderLocalNewer { email: email() })),
            ("order-local-newer", String::new(), [0; 3])
        );
        assert_eq!(
            event_parts(Some(&SyncEvent::MoveRefused {
                name: "Boss".into()
            })),
            ("move-refused", "Boss".to_owned(), [0; 3])
        );
        assert_eq!(event_parts(None), ("", String::new(), [0; 3]));
    }
}
