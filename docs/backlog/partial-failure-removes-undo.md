---
worth: yes
where: src/mail_work.rs:682
added: 2026-12-04
---
# A selection that failed in part has no Undo

The user selects many rows and archives, trashes or moves them. If one row fails, `collect_results` sets no
`undoable`, and the app shows no Undo notice for the rows that moved. This is older than the Trash refusal of a
scheduled message, but that refusal makes it more frequent.

The fix applies to each action with Undo, not only to drafts. Do it together with
[action-error-not-visible.md](action-error-not-visible.md): the Undo notice and the error share one toast slot. Show
the error in the same notice as the Undo (for example "9 conversations moved to Trash; 1 could not: …"). Do not show
a second notice after the Undo notice, because it removes the Undo.
