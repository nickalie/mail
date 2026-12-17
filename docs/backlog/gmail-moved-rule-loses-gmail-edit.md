---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:334
added: 2026-12-17
---
# A rule moved to another account deletes a Gmail edit of its filter with no log entry

In the link loop of the Gmail pass, a link whose rule is not in the account logs Gmail's version
(`ChangedThenDeleted`) only when the rule is gone from the device. When the user moves rule R to another account,
and edits the filter of R in Gmail web at the same time, the pass deletes the edited filter and logs nothing. The
Gmail edit is lost with no undo.

Possible fix: log each such link with a Gmail edit, also for a moved rule. The undo must then make a new rule, not
restore R with its id.
