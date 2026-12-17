---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:153
added: 2026-12-17
---
# Gmail pairing M3 by count can link a synced rule to an unrelated filter

Rule 1 of the design decision M3 pairs the only gone filter with the only new filter, with no other check. If, between
two passes, the user deletes the filter of synced rule R in Gmail and makes an unrelated filter F9, the pass reads this
as an edit of R: R becomes F9, with a `Changed` log entry. An undo of that entry then pushes the old form of R and
deletes F9.

A link pairs by count, or by the action alone, only when the pass takes Gmail's change for it: its rule is in the
account and on, and has no edit here that Gmail can't run or that is newer than the last list (review fixes of task
#143). Such a link still pairs by count, because the design asks for it: an edit in Gmail web can give the filter a new
id.

Possible fix (a design decision): pair by count only when the criteria or the action are near, or log the undo of such
a pairing as a delete of R and an import of F9.
