---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/view.rs:433
added: 2026-12-17
---
# Details of an Outlook rule can show default values as parts

`predicate_lines` and `outlook_lines` do not remove default values (`null`, `false`, empty lists). If Graph sends
them, Details shows conditions and actions that the rule does not have. The Outlook pass stores each read-only rule
as Graph sends it (`merge.rs`). Only the setting `rules_sync_outlook`, which is off by default, keeps users from this
fault. Fix it before that setting goes on.

Send `conditions`, `exceptions` and `actions` through `outlook::filled` (make it `pub(super)`) before the lines are
made. Add a view test with the nulls and defaults of the mapping test.
