---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:215
added: 2026-12-17
---
# A Gmail filter that a failed delete left in `doomed` goes without a check for a Gmail edit

`State::doomed` keeps only the ids of the filters that must go. When a delete fails, the next pass keeps the id while
Gmail lists it, and deletes the filter again. The pass does not compare the filter with the form that it had when the
pass doomed it. If the user edited that filter in Gmail between the two passes, and Gmail kept the id, the pass deletes
the edited filter with no log entry and no undo.

This occurs only if Gmail keeps the id of a filter after an edit. The Gmail API has no update of a filter, so this is
rare. `adopt` already checks the form of the filter that it dooms (review fix of task #143).

Possible fix: keep the canonical form next to each doomed id (a change of the state JSON, with a serde default), and
drop the id from `doomed` when the listed form is different. Then the step for unknown filters imports the filter or
marks it read-only.
