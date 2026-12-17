---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:794
added: 2026-12-17
---
# No test covers `adopt` when the user changed the old filter in Gmail

`adopt` dooms the filter that a lost create replaced only when Gmail still lists it with the linked form. The test
`a_filter_made_without_an_answer_is_linked_once` covers only an old filter with no change. If the form check goes or
compares the wrong value, the pass deletes a filter that the user changed in Gmail, and no test fails.

Possible fix: in that test, or in a sibling test, after the lost create, replace F0 in place with a different filter
that keeps the id "F0". Sync, and make sure that F0 stays on Gmail, that the rule is linked to F1, and that the log has
an `Added` entry for the content of F0.
