---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:3418
added: 2026-12-17
---
# A Gmail body download writes over a draft save that waits for upload

`store_hydrated_body` writes the body that it downloaded on the stored message. It does not look for a queued
`save_draft` or `send` action of that message. `store_resources` skips such a draft
(`repo::actions::has_pending_remote_creation`).

A possible failure: a reply draft is uploaded as message M1. An agent reads the conversation again. The reader stores
the thread, releases `GmailApi::threads`, and starts the body downloads. The agent edits the draft, and a `save_draft`
waits. Then `store_hydrated_body(M1)` writes the old Gmail body over the new local body, and the actor uploads the old
body. The edit is lost here and on Gmail. `prefetch.rs` and `hydrate_now` use the same path. The base had the same
window.

To correct it, return no threads from `store_hydrated_body` when `has_pending_remote_creation` is true for the
message, as `store_resources` does. Add a test with the held read of the Gmail stub (`Gmail::held`).

This is from a read of the code only. No test confirms it.
