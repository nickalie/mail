---
worth: yes
where: crates/flectar-mail-core/src/lib.rs:13279
added: 2026-12-04
---
# A folder move or Spam of a draft conversation does nothing

The default grouping is by conversation. In Drafts, a row then acts on its conversation (`MailTarget::Thread`). The
user moves a new draft to a folder, or marks it as spam. The draft stays in Drafts, and no notice shows.

The cause is in `apply_thread_action_in`. A conversation action takes in drafts only for Archive, Trash and Delete
permanently. A folder move, Spam and Not spam skip the drafts. For a conversation that has only a draft, the action
queues nothing. `collect_results` in `src/mail_work.rs` counts the row as done and shows no Undo.

The grouping by messages (`MailTarget::Message`) moves the draft. This behavior is older than the fix for Trash of a
draft that is only on this device.

Decide what a move of a conversation in Drafts does with its drafts. Then add the other move kinds to
`include_drafts`, or tell the user that the draft did not move.
