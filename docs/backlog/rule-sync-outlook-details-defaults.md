---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/view.rs:433
added: 2026-12-17
---
# Details of an Outlook rule can show default values as parts

`predicate_lines` and `outlook_lines` do not remove the default values that Graph sends (`null`, `false`, empty
lists). Then Details shows conditions and actions that the rule does not have. No code gets there now: only Gmail
read-only items are stored. Fix it with the Outlook pass (S3).

Send `conditions`, `exceptions` and `actions` through `outlook::filled` (make it `pub(super)`) before the lines are
made. Add a view test with the nulls and defaults of the mapping test.
