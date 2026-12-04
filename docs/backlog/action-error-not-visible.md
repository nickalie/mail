---
worth: yes
where: src/main.rs:6508
added: 2026-12-04
---
# Some errors of a message action do not show

The core can refuse a queued archive, trash, spam or move. `src/mail_work.rs` then shows the error in the notice
toast. Other callers still give "Message action failed: …" only to `set_render_status`. That sets `render-message`
in `ui/app.slint`, and only the private property `render_status` reads it. No visible element shows it.

These callers stay:

- `src/main.rs`: the toolbar, the row menu, Empty Trash and a drop on a mailbox. They report an error that occurs
  before the action goes to the queue, for example "a message action is already pending".
- `src/reader_window.rs`: an action from the reader window.

Show these errors in the notice toast (`crate::undo::tell`) too. See
[partial-failure-removes-undo.md](partial-failure-removes-undo.md) for a batch in which some rows moved.
