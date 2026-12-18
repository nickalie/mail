---
worth: yes
where: crates/flectar-mail-core/src/jmap/sync_tests.rs:5109
added: 2026-12-18
---
# The JMAP catch-up test does not cover the filter for a left-out folder

`a_folder_synced_again_catches_up_after_a_restart` sets `backfill_done = 1` on all folders before the pass with
Lists left out. Thus `check_folders` skips the folder because of `!folder.backfill_done`, and the condition
`repo::folders::syncs(folder, &unsynced)` in `check_folders` has no effect on the result. If somebody removes that
condition, the test still passes. Sync on, then Sync off before a pass, leaves `backfill_done = 0` on a left-out
folder, and then only `syncs` prevents a full download of that folder.

A possible fix: call `repo::folders::reopen_backfill(conn, 10)` in the setup, before the first pass, and keep the
assertion that `Email/query` is empty.
