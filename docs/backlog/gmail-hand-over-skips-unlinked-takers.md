---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:707
added: 2026-12-17
---
# A rule without a link that takes the old filter of an edited rule shows as a twin for one pass

`hand_over` moves filters only between the linked rules that changed here (`pushes`). A rule without a link (a new
rule, a rule left as `Twin`, or a rule that the user turned on) is not a taker. The old filter of an edited rule is not
in `taken`, so the pass queues a create for the rule without a link. The creates run in rule order. When that rule
comes before the edited rule, Gmail refuses its create ("Filter already exists"), and `create()` returns `Twin`,
because the link of the edited rule still owns the filter. Then the create of the edited rule makes its new filter and
deletes the old one.

Result: Gmail has no filter for the rule without a link, and the status shows it on this device as a twin, until the
next pass (up to 30 minutes). The next pass makes its filter. No rule and no filter is lost. The comment "Another rule
here does the same" in `create()` is then not true.

Possible fix: let `hand_over` accept the rules without a link as takers (the taker gets the link, and the edited rule
gets a new filter). Or run the creates of linked rules before the creates of rules without a link. Add a pass test:
rule A without a link and rule B linked to filter b; edit B to c and A to b; one pass links A to b.
