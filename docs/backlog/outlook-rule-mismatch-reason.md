---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/outlook.rs:509
added: 2026-12-17
---
# Outlook inbox rules that do not round-trip get the read-only reason "combines its conditions"

When `canonical(render(rule))` and the canonical item differ, `outlook::parse` always returns
`ReadOnlyWhy::Combined`. Items with one condition also go to this branch, for example
`subjectContains: [" Invoice"]` (`parse_predicates` keeps the space and `predicate` trims it),
`withinSizeRange: {maximumSize: 99}` (render adds `minimumSize: 0`), or a `displayName` that is not a string. The
Details sheet then shows a reason that is not true. The rule stays read-only, thus no rule changes.

Return `ReadOnlyWhy::Condition`, or a new variant with its own text, for a general mismatch. Keep `Combined` for the
explicit checks in `parse_predicates` and `predicates`. Possibly also trim the text values in `parse_predicates`.
