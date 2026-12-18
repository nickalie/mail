---
worth: yes
where: crates/flectar-mail-core/src/db/repo/folders.rs:710
added: 2026-12-18
---
# A left-out JMAP folder that the server renames syncs again with no catch-up

`unsynced_folders` holds folder paths. When a different client renames a left-out mailbox, or its parent,
`sync_mailboxes` calls `repo::folders::upsert_jmap`. This writes the new `folders.path`, but the old path stays in
`unsynced_folders` (and in `hidden_folders`). The folder then syncs, but `backfill_done` stays 1, because only
`Core::set_folder_synced` calls `reopen_backfill`. Thus `check_folders` does not list the folder, the mail that
arrived while it was left out does not download, and `agent_coverage` can report the folder as up to date. The
choice of the user to leave the folder out is also lost.

A possible fix: when `upsert_jmap` changes the path of a known `jmap_id`, move the `unsynced_folders` and
`hidden_folders` entries to the new path, as `rename_tree` does. At a minimum, call `reopen_backfill` when the old
path was left out. Add a test in `crates/flectar-mail-core/src/jmap/sync_tests.rs` that renames a left-out mailbox
on the server.

This existed before the fix of task #186. It is from a read of the code only. No test confirms it.
