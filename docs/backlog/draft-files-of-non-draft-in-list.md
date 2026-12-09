---
worth: yes
where: crates/flectar-mail-core/src/db/repo/threads.rs:86
added: 2026-12-09
---
# The list and the search read the files of a message that is no longer a draft

The `draft_attachments` subqueries in `SUMMARY_SELECT`, `MESSAGE_SUMMARY_SELECT`, `threads::recompute` and
`search.rs` (`has:attachment`, `filename:`) join on `draft_id = m.id` and do not check `m.is_draft = 1`. The reader
(`Core::show_draft_files`) uses the files of a draft only when `is_draft` is set.

Gmail and JMAP sync can set `is_draft = 0` on a local draft and keep its `draft_attachments` rows. Only
`cleanup_orphaned_draft_files` (`lib.rs`) removes these rows, at the next start. Until then, the list and the search
show the files of the draft, and the reader shows the synced files. The effect is only in the UI and stops at the
restart.

Fix: put the draft check into each of these subqueries, for example
`JOIN messages dm ON dm.id = d.draft_id AND dm.is_draft = 1`. One shared SQL fragment for "the files of a draft"
keeps the five places the same.
