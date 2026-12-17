---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:917
added: 2026-12-17
---
# `adopt` can link a pending create to an Outlook rule that is read-only

`adopt` links the rule in `state.pending` to the first listed item with the same canonical form that no link knows
and that is not doomed. It does not call `side.locked`. The canonical form of `outlook::canonical` leaves out
`isReadOnly` and `hasError`, so a read-only item can match. The other paths of `plan` that link or take over an item
check `side.locked` first (2.3).

Sequence: a rule becomes NowReadOnly, the user does an undo, the pass sends a create and stores `pending`, and the
POST fails or its answer is lost. On the next pass, `adopt` links the rule to the read-only item. `version` gives
`Err(Locked)`, the fate is `Fate::Server`, and the pass deletes the local rule again (with an undo entry) and logs
NowReadOnly. If the create did get to Outlook, the pass can also import the new item as a new local rule. The
trigger is narrow and the result is one local delete, not a loop.

Possible fix: give `side` to `adopt` (one caller) and add `&& side.locked(filter).is_none()` to its `find`
predicate. Also change its doc comment ("if Gmail listed it"): the Outlook pass uses it too.
