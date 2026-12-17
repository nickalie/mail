---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:1254
added: 2026-12-17
---
# When both orders changed, the Outlook order loses also when it is newer

When the order changed here and on Outlook, `arrange` always keeps the order here and logs `OrderLocalNewer`, with
undo. It does not look at `last_ok_at`. The module doc and the doc of `SyncEvent::OrderLocalNewer` say that the newer
change wins (C1). Thus an older local order can replace a newer Outlook order. Undo restores the Outlook order.

Possible fix: keep the time of the last local order change, and let the Outlook order win when the local move is
older than `last_ok_at`. If the local order must always win, write that in the module doc and in the
`OrderLocalNewer` doc.
