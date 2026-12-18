//! The two switches of the sync of rules in Settings → Rules: one for
//! Gmail and one for Outlook. Each covers all accounts of its provider on
//! this device, and both are off by default.
//!
//! - On: the first merge runs for each account that lets the app change its
//!   settings. The other accounts ask for that permission first.
//! - Off: the sync stops, with no call to the server. The rules stay on this
//!   device and on the server as they are. The one-way push does not put
//!   copies of them on the server, and does not ask to.

use super::state::{self, SyncProvider};
use crate::Core;
use crate::db::repo;
use crate::db::repo::server_rules::Mirror;
use crate::error::Result;
use crate::models::{AccountConfig, ServerRules};
use crate::server_rules::{Backend, backend, mirror_now};
use rusqlite::Connection;

/// The switches, as Settings → Rules shows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RulesSyncSwitches {
    /// The sync with Gmail is on.
    pub gmail: bool,
    /// The sync with Outlook is on.
    pub outlook: bool,
    /// The addresses of the accounts that the Gmail switch covers. None:
    /// the page shows no Gmail switch.
    pub gmail_accounts: Vec<String>,
    /// The same for Outlook.
    pub outlook_accounts: Vec<String>,
}

/// The server of `provider`'s accounts.
fn backend_of(provider: SyncProvider) -> Backend {
    match provider {
        SyncProvider::Gmail => Backend::Gmail,
        SyncProvider::Outlook => Backend::Outlook,
    }
}

/// The accounts that the switch of `provider` covers.
fn covered(conn: &Connection, provider: SyncProvider) -> Result<Vec<AccountConfig>> {
    Ok(repo::accounts::list_configs(conn)?
        .into_iter()
        .filter(|config| backend(config) == Some(backend_of(provider)))
        .collect())
}

/// Stops the sync of account `account_id` on this device: forgets its
/// state, takes back the permission that the push reads, and keeps the mark
/// that the user turned the sync off.
fn stop(conn: &Connection, account_id: i64) -> Result<()> {
    let mirror = repo::server_rules::mirror(conn, account_id)?;
    repo::server_rules::set_mirror(
        conn,
        account_id,
        &Mirror {
            allowed: false,
            refused: false,
            ..mirror
        },
    )?;
    state::delete(conn, account_id)?;
    state::set_off(conn, account_id, true)
}

impl Core {
    /// The switches of the sync of rules, and the accounts that each
    /// covers.
    pub async fn rules_sync_switches(&self) -> Result<RulesSyncSwitches> {
        self.db
            .read(|conn| {
                let settings = repo::settings::get(conn)?;
                let emails = |provider| -> Result<Vec<String>> {
                    Ok(covered(conn, provider)?
                        .into_iter()
                        .map(|config| config.email)
                        .collect())
                };
                Ok(RulesSyncSwitches {
                    gmail: settings.rules_sync_gmail,
                    outlook: settings.rules_sync_outlook,
                    gmail_accounts: emails(SyncProvider::Gmail)?,
                    outlook_accounts: emails(SyncProvider::Outlook)?,
                })
            })
            .await
    }

    /// Turns the sync of rules with `provider` on or off on this device,
    /// for all accounts of that provider, and gives where their rules run.
    /// On: the first merge runs for each account that lets the app change
    /// its settings, and the others ask for that. Off: no account calls the
    /// server, and the rules stay as they are on both sides. An account
    /// that fails is left out, and keeps its failure.
    pub async fn set_rules_sync(
        &self,
        provider: SyncProvider,
        on: bool,
    ) -> Result<Vec<ServerRules>> {
        // The switch and the mark of each account change in one
        // transaction, so that no pass sees the one without the other.
        let configs = self
            .db
            .write(move |conn| {
                let tx = conn.transaction()?;
                let mut settings = repo::settings::get(&tx)?;
                match provider {
                    SyncProvider::Gmail => settings.rules_sync_gmail = on,
                    SyncProvider::Outlook => settings.rules_sync_outlook = on,
                }
                repo::settings::set(&tx, &settings)?;
                let configs = covered(&tx, provider)?;
                for config in &configs {
                    // A switch-on after a switch-off starts again from the
                    // stop: a pass or a consent that ended while the switch
                    // was off keeps no state and no permission.
                    if !on || state::is_off(&tx, config.id)? {
                        stop(&tx, config.id)?;
                    }
                    if on {
                        state::set_off(&tx, config.id, false)?;
                    }
                }
                tx.commit()?;
                Ok(configs)
            })
            .await?;
        self.bus.emit(crate::events::CoreEvent::MailRulesChanged);
        let ctx = self.sync_ctx();
        let mut checked = Vec::new();
        for config in configs {
            let account_id = config.id;
            // Off, this is the push without the permission: it reads only
            // this device. It waits for a pass that runs now.
            match mirror_now(&ctx, &config, None).await {
                Ok(Some(found)) => checked.push(found),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(account_id, %error, "rules sync switch: the account failed");
                }
            }
        }
        self.bus.emit(crate::events::CoreEvent::MailRulesChanged);
        Ok(checked)
    }
}
