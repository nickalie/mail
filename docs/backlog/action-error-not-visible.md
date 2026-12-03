---
worth: yes
where: src/mail_work.rs:414
added: 2026-12-04
---
# The error of a message action does not show

When archive, trash, spam or move fails, the app calls `set_render_status` with "Message action failed: …". That
sets `render-message` in `ui/app.slint`, and only the private property `render_status` reads it. No visible element
shows it. Thus the user does not see why a row stayed in the list.

For example, Trash refuses a message in **Scheduled**, or a conversation that contains one. Delete then seems to do
nothing. `src/main.rs` and `src/reader_window.rs` send other action errors to the same property.

Show the error in the notice toast (`crate::undo::tell`) when no Undo notice shows. See
[partial-failure-removes-undo.md](partial-failure-removes-undo.md) for a batch in which some rows moved.
