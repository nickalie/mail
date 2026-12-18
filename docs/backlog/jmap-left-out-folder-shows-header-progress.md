---
worth: maybe
where: crates/flectar-mail-core/src/sync/engine.rs:1972
added: 2026-12-18
---
# A left-out JMAP folder can show header progress that does not end

A JMAP folder that syncs again gets `backfill_done = 0` ("must catch up"). If the user turns Sync off again before a
pass, `Core::set_folder_synced` keeps `backfill_done` at 0. `status_for_account` counts JMAP folders without a check
of `unsynced_folders` (the Exchange branch has that check), so `get_sync_status` shows the phase `headers` with done
less than total.

No caller in the app reads this phase now. Only an IMAP e2e test reads `state`. A possible fix: do not count the
folders in `unsynced_folders` for JMAP, as the Exchange branch does. Keep `backfill_done` at 0, because the folder
must still catch up when it syncs again.
