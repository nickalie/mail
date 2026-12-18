---
worth: maybe
where: crates/flectar-mail-core/src/sync/exchange.rs:218, crates/flectar-mail-core/src/sync/gmail.rs:5698
added: 2026-12-18
---
# An Exchange or Gmail worker can sync with settings older than the store

These workers use the settings that `AccountHandle::update_settings` sends to them. Two quick changes can be sent in
the opposite order of their commits, and a change during a restart of the worker is not sent to it. The worker then
syncs with the older settings until the next change or a restart of the app. For example, the older mail of a longer
mail history does not come. The download of message text on IMAP (`drain_missing_bodies`) has the same fault.

The IMAP, JMAP and POP3 workers read the stored settings with `current_settings` (`sync/engine.rs`) before each
pass. A possible fix: use the same function in these places. This is from a read of the code only.
No test confirms it.
