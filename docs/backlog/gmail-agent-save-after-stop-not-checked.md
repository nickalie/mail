---
worth: later
where: crates/flectar-mail-core/src/sync/gmail.rs:4030
added: 2026-12-05
---
# An agent's save that is queued during the Gmail check uploads without a check

If the draft changed in another app, `save_remote_draft` stops the save and deletes the `agent_drafts` row. If the
agent saved the draft again during the check, that newer save stays in the queue. Without the row, it uploads without
a check. It can then replace the text of the user, or change a draft in Trash.

A sync between the two saves usually deletes the old local draft, and the newer save fails with no harm. Thus the
fault also needs a sync that fails or does not see the change.

To correct it, cancel the `pending` `save_draft` actions of the draft in the transaction that deletes the row. Do this
only if the row existed, because a save of the user also deletes it.

This is from a read of the code only. No test confirms it.
