---
worth: maybe
where: crates/flectar-mail-core/src/sync/engine.rs
added: 2026-12-18
---
# A left-out IMAP folder that the user opens gets at most 200 new messages each time

A folder that this device leaves out of its sync gets its new mail only when the user opens it. Each open downloads
at most 200 new messages. A folder with more new mail needs more opens before it shows all of it.

This existed before the fix of task #186, which made the cycle continue on `forward_remaining` for the folders that
sync. Find out if an open of a left-out folder can continue on `forward_remaining` in the same way, with no wait for
the Inbox or for user actions.
