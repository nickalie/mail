---
worth: maybe
where: src/mail_rules.rs:307
added: 2026-12-17
---
# Settings → Rules makes its rows and whole-rule notes in UI code

Two parts of the page have no unit test, and one part is a copy of the core:

- `refresh()` makes the list of locked rows and rule rows in its spawn callback. No test examines the `id` of each
  locked row or the `first` and `last` flags. Move the loop into a function, for example `rows_of(rules, syncs, …)`,
  and test that function.
- `ui/components/rule-editor.slint` and `actions_changed` calculate the whole-rule notes again, instead of with
  `gmail::notes`, `outlook::notes` and `rules::files_away`. The copies are correct now, but no test finds a
  difference later. Give the editor flags from the core functions, and remove the copies.
