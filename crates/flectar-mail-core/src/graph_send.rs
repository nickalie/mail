//! Sending the mail of Microsoft accounts. It goes over SMTP, and through
//! Microsoft Graph when Microsoft refuses the SMTP sign-in with 5.7.139, as it
//! does where Authenticated SMTP is turned off (#670). Graph gets the app's own
//! message, so it goes out as it would have over SMTP.

use crate::db::repo;
use crate::error::{CoreError, Result};
use crate::exchange::BeforeSend;
use crate::graph::{self, MimeSend};
use crate::models::{AccountConfig, AuthKind, MailProtocol, Provider, now_ms};
use crate::oauth::providers::MS_MAIL_SEND_SCOPE;
use crate::smtp;
use crate::sync::engine::{self, SyncCmd, SyncCtx};
use crate::{Core, CoreEvent};

/// When sends that wait for the user's permission are tried again by
/// themselves: an administrator may turn SMTP on meanwhile, or the user may
/// allow the app on another device.
pub(crate) const PERMISSION_RETRY_MS: i64 = 60 * 60 * 1000;

/// A message ready to go out.
pub(crate) struct Message<'a> {
    pub from: &'a str,
    pub recipients: &'a [String],
    /// With its Bcc field.
    pub raw: &'a [u8],
    /// When it must have gone out by, as in [`smtp::send_raw_before`].
    pub deadline: Option<i64>,
}

/// How a message was handed over.
#[derive(Debug)]
pub(crate) enum Submission {
    /// To the SMTP server, with its answer.
    Smtp(Result<()>),
    /// To Graph, which took it. Exchange files its copy in Sent Items.
    Graph,
    /// Graph took the sender for one the mailbox may not send as.
    SenderRefused(String),
}

/// Whether the mail of `config` may go through Graph. Graph sends from the
/// mailbox of the user who signed in, so a shared mailbox stays with SMTP.
fn applies(config: &AccountConfig) -> bool {
    config.provider == Provider::Microsoft
        && config.auth_kind == AuthKind::Oauth2
        && matches!(
            config.mail_protocol,
            MailProtocol::Imap | MailProtocol::Pop3
        )
        && !config.is_shared_mailbox()
}

/// Hand `message` over: by SMTP, or through Graph when Microsoft refuses the
/// SMTP sign-in. An account whose mail Graph took before starts with Graph,
/// and goes back to SMTP when Graph turns a message down.
pub(crate) async fn submit(
    ctx: &SyncCtx,
    config: &AccountConfig,
    message: &Message<'_>,
    before: BeforeSend<'_>,
) -> Result<Submission> {
    let account_id = config.id;
    let applies = applies(config);
    let preferred = applies
        && ctx
            .db
            .read(move |conn| repo::graph_sends::preferred(conn, account_id))
            .await?;
    let mut turned_down = None;
    if preferred {
        match through_graph(ctx, config, message, before).await {
            Ok(MimeSend::Accepted) => return Ok(Submission::Graph),
            // Nothing went out, and SMTP may be on again.
            refusal @ (Ok(_) | Err(CoreError::NeedsSendPermission)) => {
                turned_down = Some(refusal);
            }
            Err(error) => return Err(error),
        }
    }
    let smtp = through_smtp(ctx, config, message, before).await;
    let to_graph = match &smtp {
        Ok(()) => {
            if preferred {
                tracing::info!(account_id, "SMTP takes the account's mail again");
                remember(ctx, account_id, false).await;
            }
            false
        }
        Err(CoreError::SendUncertain(_)) => false,
        // Graph's answer says more than why SMTP didn't help either.
        Err(_) if turned_down.is_some() => true,
        Err(error) => applies && smtp::refuses_sign_ins(error),
    };
    if !to_graph {
        return Ok(Submission::Smtp(smtp));
    }
    let outcome = match turned_down {
        Some(outcome) => outcome,
        None => {
            tracing::info!(
                account_id,
                "SMTP refuses the account's sign-in; sending through Microsoft Graph"
            );
            through_graph(ctx, config, message, before).await
        }
    };
    match outcome? {
        MimeSend::Accepted => {
            remember(ctx, account_id, true).await;
            Ok(Submission::Graph)
        }
        MimeSend::SenderRefused(reason) => Ok(Submission::SenderRefused(reason)),
        // The mailbox or its organization lets no app send this way.
        MimeSend::Refused {
            reason,
            forbidden: true,
        } => Err(CoreError::ExchangeRefused(format!(
            "Microsoft doesn't let apps send mail from this mailbox ({reason}). An administrator can turn on Authenticated SMTP for it"
        ))),
        MimeSend::Refused { reason, .. } => Err(CoreError::ExchangeRefused(format!(
            "Microsoft refused the message ({reason})"
        ))),
        MimeSend::TooLarge => Err(CoreError::ExchangeRefused(
            "this message is too large. Microsoft has Authenticated SMTP turned off for this mailbox, and takes messages without it only up to 4 MB, which is about 2 MB of files. Send large files by link, or ask an administrator to turn on Authenticated SMTP for the mailbox".into(),
        )),
    }
}

/// Remember whether the account starts with Graph. Best effort: the message
/// went out, and a failure here must not send it again.
async fn remember(ctx: &SyncCtx, account_id: i64, graph: bool) {
    let saved = ctx
        .db
        .write(move |conn| {
            if graph {
                repo::graph_sends::prefer(conn, account_id)
            } else {
                repo::graph_sends::forget(conn, account_id)
            }
        })
        .await;
    if let Err(error) = saved {
        tracing::warn!(account_id, %error, "could not remember how the account sends");
    }
}

async fn through_graph(
    ctx: &SyncCtx,
    config: &AccountConfig,
    message: &Message<'_>,
    before: BeforeSend<'_>,
) -> Result<MimeSend> {
    // One that can't go this way asks for no permission.
    if !graph::fits_send_mime(message.raw) {
        return Ok(MimeSend::TooLarge);
    }
    let token = ctx
        .tokens
        .access_token_for_scope(config.id, Provider::Microsoft, MS_MAIL_SEND_SCOPE)
        .await
        .map_err(|error| match error {
            CoreError::NeedsReauth => CoreError::NeedsSendPermission,
            // Worded as a lost connection, which a send waits out.
            CoreError::Offline => {
                CoreError::Network("could not connect to Microsoft's sign-in".into())
            }
            error => error,
        })?;
    if message
        .deadline
        .is_some_and(|deadline| now_ms() >= deadline)
    {
        return Err(CoreError::Network(
            "the time to send this message ended before it went out".into(),
        ));
    }
    graph::send_mime(config.proxy_owner(), &token, message.raw, before()).await
}

async fn through_smtp(
    ctx: &SyncCtx,
    config: &AccountConfig,
    message: &Message<'_>,
    before: BeforeSend<'_>,
) -> Result<()> {
    let auth = smtp::account_auth(ctx, config).await?;
    let send = async |auth: &smtp::SmtpAuth| {
        smtp::send_raw_before(
            config,
            auth,
            message.from,
            message.recipients,
            message.raw,
            message.deadline,
            before(),
        )
        .await
    };
    match send(&auth).await {
        Err(CoreError::Auth(_)) if config.auth_kind == AuthKind::Oauth2 => {
            // AUTH rejection happens before MAIL FROM/DATA, so it is safe
            // to invalidate an unexpectedly stale provider token and retry
            // the connection once without risking a duplicate delivery.
            tracing::info!(
                account_id = config.id,
                provider = ?config.provider,
                "SMTP rejected cached OAuth token; refreshing once"
            );
            if let smtp::SmtpAuth::XOAuth2(rejected) = &auth {
                engine::invalidate_rejected(ctx, config, rejected).await?;
            }
            let token = engine::access_token(ctx, config).await?;
            send(&smtp::SmtpAuth::XOAuth2(token)).await
        }
        result => result,
    }
}

impl Core {
    /// Let the app send the mail of Microsoft account `account_id` through
    /// Microsoft Graph, which Microsoft asks the user in the browser
    /// `open_url` opens. The sends that wait for it then go out.
    pub async fn allow_sending_through_graph(
        &self,
        account_id: i64,
        open_url: impl FnOnce(String) -> std::result::Result<(), String> + Send,
    ) -> Result<()> {
        self.graph_token_with_consent(account_id, MS_MAIL_SEND_SCOPE, open_url)
            .await?;
        self.db
            .write(move |conn| repo::graph_sends::release(conn, account_id))
            .await?;
        self.nudge(Some(account_id), || SyncCmd::RunActions).await;
        Ok(())
    }

    /// The user won't let the app send through Graph for now: the messages
    /// of account `account_id` that wait for it fail and stay in Drafts.
    /// Scheduled ones stay in Scheduled.
    pub async fn decline_sending_through_graph(&self, account_id: i64) -> Result<()> {
        let failed = self
            .db
            .write(move |conn| repo::graph_sends::decline(conn, account_id))
            .await?;
        for (action_id, error) in failed {
            self.bus.emit(CoreEvent::ActionState {
                action_id,
                state: "failed".into(),
                error,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "graph_send_tests.rs"]
mod tests;
