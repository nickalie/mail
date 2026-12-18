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

The same write also clears the paperclip. `store_body` sets `messages.has_attachments` from the downloaded parts only.
If the save that waits added the first file of the draft, the flag becomes 0. `store_resources` keeps the flag of a
message with a cached body, thus a sync of metadata does not correct it. The draft keeps its file, but the list shows no
paperclip and `has:attachment` does not find the draft. The next save or the next full read corrects the flag. Since
the merge of upstream pull request 989, the lists and the search read only this flag. Before, the fork also looked in
`draft_attachments`.

To correct both, return no threads from `store_hydrated_body` when `has_pending_remote_creation` is true for the
message, as `store_resources` does. Add a test with the held read of the Gmail stub (`Gmail::held`). The
test must attach a file in the save that waits, and expect the new body, the paperclip and a result of
`has:attachment`.

This is from a read of the code only. No test confirms it.
