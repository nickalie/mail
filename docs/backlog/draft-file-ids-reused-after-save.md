---
worth: yes
where: crates/flectar-mail-core/src/draft_files.rs:14
added: 2026-12-09
---
# The id of a file of a draft can change after a save

The list and the reader give a file of a draft the negative `id` of its `draft_attachments` row
(`draft_files::staged_file_id`). `draft_attachments.id` is an `INTEGER PRIMARY KEY` without `AUTOINCREMENT`
(`001_init.sql`). `save_draft_as` (`lib.rs`) deletes all rows of the draft and inserts them again at each save.
Thus SQLite can give a freed `id` to a different file. Example: the user removes `a.png` and keeps `b.png`. Then
`b.png` can get the old `id` of `a.png`.

Until the UI reloads on `MailUpdated`, the reader keeps its selection and its thumbnails by `id`. In that time,
"Download" can export the bytes of `b.png` with the name `a.png`, and a new picture can show the old thumbnail.
`Core::staged_file_path` finds the row by `id` only, so it does not see the change.

Fix: keep the `id` of a file stable across saves. `save_draft_as` can keep the rows whose `file_path` did not change
and delete or insert only the others. Do not add a migration for `AUTOINCREMENT`: the fork and upstream share the
migration numbers. A check of `draft_id` in `staged_file_path` alone does not stop a reuse inside one draft.
