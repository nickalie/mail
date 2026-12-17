---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/mod.rs:295
added: 2026-12-17
---
# The Gmail sync can't change a synced rule while Gmail holds 1,000 filters

The pass changes a synced rule on Gmail with a create of the new filter, then a delete of the old one. When Gmail
already holds 1,000 filters, Gmail refuses the create. The status then shows the rule on this device with the reason
`Unsupported`, and the pass goes on with the other writes. The old filter stays on Gmail and runs the old version. Each
pass tries the create again.

The status code of Gmail at the limit is not confirmed.

Possible fix: when the account is at `MOST_FILTERS`, delete the old filter first, then create the new one. Keep the
old item in `pending` or the log, so that a create that fails after the delete can put it back.
