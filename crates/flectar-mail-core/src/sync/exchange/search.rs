//! Searching a Microsoft Graph mailbox for mail this device doesn't keep.
//! What it finds comes with its immutable ID, as in the sync, so the sync
//! knows it from then on, wherever it moves.

use super::{Stored, graph_folders, graph_known, publish, store_new};
use crate::db::repo;
use crate::error::{CoreError, Result};
use crate::exchange::mail::Item;
use crate::graph::mail::{Mail, Query};
use crate::models::{AccountConfig, ServerSearchCursor, roles};
use crate::search::Expr;
use crate::search::server::{self, Folders, GraphSearch, Listed};
use crate::sync::engine::{SERVER_SEARCH_PAGES, ServerHits, SyncCtx};
use crate::sync::ingest::Importer;
use std::collections::{HashMap, HashSet};

/// The most messages one `$search` gives, whatever their pages.
const MOST_FOUND: u64 = 1000;

/// The purposes of the account's folders by the server's ids of them.
type Places = HashMap<String, Option<String>>;

async fn places(ctx: &SyncCtx, account_id: i64) -> Result<Places> {
    let folders = ctx
        .db
        .read(move |conn| repo::ews::synced_folders(conn, account_id))
        .await?;
    Ok(folders
        .into_iter()
        .map(|folder| (folder.ews_id, folder.role))
        .collect())
}

/// Whether `item` can be what `tree` looks for. Trash and Spam stay out of a
/// search that names no folder, as mail lists leave them out.
fn wanted(tree: &Expr, item: &Item, role: Option<&str>) -> bool {
    if !tree.names_folder() && matches!(role, Some(roles::TRASH | roles::SPAM)) {
        return false;
    }
    let listed = Listed {
        role,
        unread: !item.is_read,
        starred: item.flagged(),
        has_attachments: item.has_attachments,
        received_ms: item.received_ms.or(item.sent_ms),
        message_id: item.message_id.as_deref(),
    };
    server::may_match(tree, &listed)
}

/// Searches the account's mail in Microsoft Graph for `tree` from `cursor`:
/// the newest `limit` messages it finds that aren't kept here, which are kept
/// as their headers, and the ones kept here already that it passes. Bodies
/// come when opened. `elsewhere` has the folders known not to be among those
/// the user sees.
pub(super) async fn search_server(
    ctx: &SyncCtx,
    config: &AccountConfig,
    graph: &Mail,
    tree: &Expr,
    cursor: &ServerSearchCursor,
    limit: usize,
    elsewhere: &mut HashSet<String>,
) -> Result<ServerHits> {
    let account_id = config.id;
    let nothing = ServerHits {
        message_ids: Vec::new(),
        next: None,
    };
    let request = server::graph(tree);
    if request == GraphSearch::Nothing {
        return Ok(nothing);
    }
    let mut places = places(ctx, account_id).await?;
    // Before the account's first sync there are no folders to place mail in.
    let mut refreshed = places.is_empty();
    if refreshed {
        places = read_folders(ctx, account_id, graph).await?;
    }
    let folder = match server::search_folders(tree) {
        Folders::Roles(named) => {
            // A message is in one folder.
            let role = named[0];
            let placed = places
                .iter()
                .find(|(_, place)| place.as_deref() == Some(role));
            match placed {
                Some((id, _)) if named.iter().all(|other| *other == role) => Some(id.clone()),
                _ => return Ok(nothing),
            }
        }
        Folders::All | Folders::Usual => None,
    };

    // Graph's results a page at a time, until enough of them aren't kept
    // here or they end.
    let mut at = cursor.clone();
    let mut ids = Vec::new();
    let mut met = HashSet::new();
    let mut missing = Vec::new();
    let mut more = true;
    for _ in 0..SERVER_SEARCH_PAGES {
        let link = at.page_token.as_deref().filter(|link| !link.is_empty());
        let page = match &request {
            GraphSearch::Search(query) => {
                let within = at
                    .sent_until
                    .as_deref()
                    .map(|day| server::sent_until(query, day));
                let query = Query::Search(within.as_deref().unwrap_or(query));
                graph.search(folder.as_deref(), query, limit, link).await?
            }
            GraphSearch::Filter(filter) => {
                let query = Query::Filter(filter);
                graph.search(folder.as_deref(), query, limit, link).await?
            }
            GraphSearch::Nothing => return Ok(nothing),
        };
        // A folder made since the last sync has mail to show too.
        let unplaced = |places: &Places, elsewhere: &HashSet<String>| {
            page.items
                .iter()
                .filter_map(|item| item.folder_id.clone())
                .filter(|id| !places.contains_key(id) && !elsewhere.contains(id))
                .collect::<Vec<_>>()
        };
        if !unplaced(&places, elsewhere).is_empty() {
            if !refreshed {
                refreshed = true;
                places = read_folders(ctx, account_id, graph).await?;
            }
            // What is in none of the folders the user sees isn't mail.
            elsewhere.extend(unplaced(&places, elsewhere));
        }

        let read = page.items.len() as u64;
        let oldest = page
            .items
            .iter()
            .filter_map(|item| item.sent_ms.or(item.received_ms))
            .min();
        let matching = page
            .items
            .into_iter()
            .filter(|item| {
                item.folder_id
                    .as_ref()
                    .and_then(|id| places.get(id))
                    .is_some_and(|role| wanted(tree, item, role.as_deref()))
            })
            .collect::<Vec<_>>();
        let matching_ids = matching
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>();
        let kept = ctx
            .db
            .read(move |conn| repo::ews::known_ids(conn, account_id, &matching_ids))
            .await?;
        let mut full = false;
        for item in matching {
            if met.contains(&item.id) {
                continue;
            }
            let new = !kept.contains(&item.id);
            // The rest of the page comes next, when what this one takes of
            // it is kept here.
            if new && missing.len() >= limit {
                full = true;
                break;
            }
            met.insert(item.id.clone());
            ids.push(item.id.clone());
            if new {
                missing.push(item);
            }
        }
        if full {
            break;
        }

        at.position += read;
        at.oldest_sent = [at.oldest_sent, oldest].into_iter().flatten().min();
        at.page_token = page.next;
        if at.page_token.is_none() {
            // One `$search` gives the newest messages it finds and stops, so
            // the mail before those is searched next, until that has nothing
            // older.
            let day = match &request {
                GraphSearch::Search(_) => at.oldest_sent.and_then(server::last_day_sent),
                _ => None,
            };
            if day.is_none() {
                more = false;
                break;
            }
            let stuck = day == at.sent_until;
            if stuck {
                if at.position < MOST_FOUND {
                    more = false;
                    break;
                }
                // What this page found shows first.
                if missing.is_empty() {
                    return Err(CoreError::Exchange(
                        "Microsoft found too many messages sent within two days to list them all. Add more words to the search.".into(),
                    ));
                }
            }
            at = ServerSearchCursor {
                sent_until: day,
                ..ServerSearchCursor::default()
            };
            if stuck {
                break;
            }
        }
        if missing.len() >= limit {
            break;
        }
    }

    let thread_ids = store_found(ctx, account_id, missing).await?;
    publish(ctx, thread_ids, Vec::new()).await;
    let message_ids = ctx
        .db
        .read(move |conn| {
            let mut message_ids = Vec::with_capacity(ids.len());
            for id in &ids {
                if let Some(kept) = repo::ews::message(conn, account_id, id)? {
                    message_ids.push(kept.id);
                }
            }
            Ok(message_ids)
        })
        .await?;
    Ok(ServerHits {
        message_ids,
        next: more.then_some(at),
    })
}

/// Brings the account's folders up to date with the server's, as a sync pass
/// starts by doing.
async fn read_folders(ctx: &SyncCtx, account_id: i64, graph: &Mail) -> Result<Places> {
    let known = graph_known(graph).await?;
    graph_folders(ctx, account_id, graph, &known).await?;
    places(ctx, account_id).await
}

/// Keeps the messages found, as their headers. Found mail notifies of
/// nothing, and rules leave it as it is. Returns the threads it's in.
async fn store_found(ctx: &SyncCtx, account_id: i64, found: Vec<Item>) -> Result<Vec<i64>> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    ctx.db
        .write(move |conn| {
            let tx = conn.transaction()?;
            // The folders as they are now.
            let folders = repo::ews::synced_folders(&tx, account_id)?
                .into_iter()
                .map(|folder| (folder.ews_id, (folder.id, folder.role)))
                .collect::<HashMap<_, _>>();
            let mut importer = Importer::new(&tx, account_id)?;
            let mut adopted = Vec::new();
            for item in &found {
                let Some((folder_id, role)) =
                    item.folder_id.as_ref().and_then(|id| folders.get(id))
                else {
                    continue;
                };
                // A sync may have brought it meanwhile.
                if repo::ews::message(&tx, account_id, &item.id)?.is_some() {
                    continue;
                }
                let stored = store_new(
                    &tx,
                    &mut importer,
                    account_id,
                    &item.id,
                    item,
                    *folder_id,
                    role.as_deref(),
                )?;
                if let Stored::SentHere(Some(thread_id)) = stored {
                    repo::threads::recompute(&tx, thread_id)?;
                    adopted.push(thread_id);
                }
            }
            let (mut thread_ids, _) = importer.finish(&tx)?;
            for thread_id in adopted {
                if !thread_ids.contains(&thread_id) {
                    thread_ids.push(thread_id);
                }
            }
            tx.commit()?;
            Ok(thread_ids)
        })
        .await
}
