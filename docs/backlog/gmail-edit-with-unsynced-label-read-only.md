---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:312
added: 2026-12-17
---
# A Gmail edit that adds a label this device doesn't know yet makes the filter read-only

`gmail::parse` gives `ReadOnlyWhy::Missing` for a `Label_…` id that is not in `gmail_labels`. The pass does not
refresh the labels first. When the user edits the filter of synced rule R in Gmail web to apply a new label, and the
pass runs before mail sync gets that label, the pass treats the edit as one that rules can never express:

- With no newer edit here, the pass deletes R (`NowReadOnly`).
- With a newer edit here, the link goes, and R gets a second filter.

When the label arrives, the same filter becomes a new rule (`Added`) with Gmail's default name. The name, Show-in tabs,
Stop here and the place of R are lost, or there are two rules and two filters.

Possible fix: treat `Missing` in the edit of a linked filter as "not known yet": keep the link and skip it for this
pass. Or refresh the Gmail labels before the plan.
