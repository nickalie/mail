---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:946
added: 2026-12-17
---
# The first Outlook merge finds the rule of a one-way item by its name

At the first merge, an inbox rule that the one-way push made (`server_rule_mirrors.ids`) goes when it comes from a
local rule that can sync now. For Outlook, "comes from" means: the name is `Flectar Mail: <rule name>`, with an
optional ` (n)`, and its one address condition is a `From is` or `To or Cc is` condition of the rule. Gmail
compares the work of the filter exactly (`server_rules::gmail::work`).

If the user renamed the rule after the last one-way push, the old item does not match. The merge then imports it as a
second rule (without the prefix), and the server keeps both. Nothing is lost, but the user sees a copy.

Possible fix: compare the conditions and actions with the items that `server_rules::outlook` makes for the rule,
with the folder ids of the pass, and ignore the name.
