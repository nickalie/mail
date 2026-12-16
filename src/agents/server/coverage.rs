//! What the lists of mail tell agents about their coverage: if sync is
//! complete, and which mail can be only on the server.

use super::{Failure, Scope, date};
use flectar_mail_core::{
    Core,
    agent_coverage::{CoverageProblem, CoverageState, MailCoverage},
};
use serde_json::{Value, json};

/// The coverage of some accounts, in the two forms that an answer has.
pub(super) struct Coverage {
    pub(super) text: String,
    pub(super) structured: Value,
}

impl Coverage {
    /// The coverage of the folders that agents can read: all of them, or only
    /// those of `account_id` or only `folder_id`. Call this before the mail is
    /// read, see `Core::agent_mail_coverage`.
    pub(super) async fn read(
        core: &Core,
        scope: &Scope,
        account_id: Option<i64>,
        folder_id: Option<i64>,
    ) -> Result<Self, Failure> {
        let mut accounts = Vec::new();
        for account in &scope.accounts {
            if account_id.is_some_and(|account_id| account_id != account.id) {
                continue;
            }
            let folders = scope
                .folders
                .iter()
                .filter(|folder| {
                    folder.account_id == account.id
                        && folder_id.is_none_or(|folder_id| folder_id == folder.id)
                })
                .map(|folder| folder.id)
                .collect::<Vec<_>>();
            // A new account has no folders until its first check lists them.
            if folder_id.is_none() || !folders.is_empty() {
                accounts.push(
                    core.agent_mail_coverage(account.id, folders, scope.readable())
                        .await?,
                );
            }
        }
        Ok(Self::new(&accounts))
    }

    fn new(accounts: &[MailCoverage]) -> Self {
        let text = match accounts {
            [] => String::new(),
            [account] => format!("Coverage: {}", text(account)),
            accounts => accounts
                .iter()
                .map(|account| {
                    format!(
                        "Coverage of account {}: {}",
                        account.account_id,
                        text(account)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        };
        Self {
            text,
            structured: accounts.iter().map(structured).collect(),
        }
    }
}

fn structured(coverage: &MailCoverage) -> Value {
    let (state, reason) = match coverage.state {
        CoverageState::UpToDate => ("up_to_date", None),
        CoverageState::Syncing => ("syncing", None),
        CoverageState::Unknown(problem) => (
            "unknown",
            Some(match problem {
                CoverageProblem::SignIn => "sign_in_needed",
                CoverageProblem::CheckFailed => "check_failed",
                CoverageProblem::ServerWait => "server_wait",
                CoverageProblem::FolderNotSynced => "folder_not_synced",
            }),
        ),
    };
    let mut fields = json!({
        "account_id": coverage.account_id,
        "state": state,
        "last_up_to_date": coverage.caught_up_at.map(date),
    });
    if let Some(reason) = reason {
        fields["reason"] = reason.into();
    }
    if let Some(from) = coverage.history_from {
        fields["history_from"] = day(from).into();
    }
    if let Some(unread) = coverage.inbox_server_only_unread {
        fields["inbox_unread_only_on_server"] = unread.into();
    }
    fields
}

fn text(coverage: &MailCoverage) -> String {
    let last = coverage.caught_up_at.map(date);
    let mut text = match (coverage.state, &last) {
        (CoverageState::UpToDate, Some(last)) => format!("up to date at {last}."),
        // Mail that has no server.
        (CoverageState::UpToDate, None) => "complete.".into(),
        (CoverageState::Syncing, _) => "still syncing, so mail can be missing.".into(),
        (CoverageState::Unknown(problem), _) => format!(
            "unknown, so mail can be missing. {}",
            match problem {
                CoverageProblem::SignIn => "The user must sign in again in Flectar Mail.",
                CoverageProblem::CheckFailed => "The last check for mail failed.",
                CoverageProblem::ServerWait => "The mail server asked Flectar Mail to wait.",
                CoverageProblem::FolderNotSynced => "Not every folder in this answer syncs.",
            }
        ),
    };
    if coverage.state != CoverageState::UpToDate {
        match last {
            Some(last) => text.push_str(&format!(" Last up to date at {last}.")),
            None => text.push_str(" It was never up to date."),
        }
    }
    if let Some(from) = coverage.history_from {
        text.push_str(&format!(" Mail before {} can be missing.", day(from)));
    }
    match coverage.inbox_server_only_unread {
        Some(Some(0)) | None => {}
        Some(Some(count)) => text.push_str(&format!(
            " Unread Inbox messages only on the server: {count}."
        )),
        Some(None) => text.push_str(" Unread Inbox messages only on the server: unknown."),
    }
    text
}

/// The date on which a mail history starts. It starts at midnight UTC.
fn day(milliseconds: i64) -> String {
    chrono::DateTime::from_timestamp_millis(milliseconds)
        .map(|time| time.date_naive().to_string())
        .unwrap_or_default()
}
