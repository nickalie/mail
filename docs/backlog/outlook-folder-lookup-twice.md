---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/mod.rs:470
added: 2026-12-17
---
# The Outlook pass can list the Graph folders two times

`outlook_context` calls `server_rules::outlook::folder_ids` two times when an inbox rule files mail into a folder
that the first lookup did not find. Each call makes a new `Folders` cache, so the second call lists the same Graph
levels again. This adds Graph requests and makes a 429 more likely.

Possible fix: let `folder_ids` take a shared lookup, or return one that the second call can use.
