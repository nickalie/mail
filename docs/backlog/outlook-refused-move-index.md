---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:1068
added: 2026-12-17
---
# A move refused near the end of the `sequence` range reads the wrong item

When a rule does not fit and no fixed item comes after it, `sequences` returns `at`, which is a position in
`slots`, not an index into `listed`. `arrange` then reads `listed[at]["displayName"]` for the `MoveRefused` entry.
The index can be out of range, which panics in the database write of the pass, or it can name an unrelated rule.
This needs a `sequence` near the 32-bit limit, so it is rare.

Possible fix: when no fixed item follows, return the list index of the last `Slot::Fixed` before the slot, and read
`listed` with `get`.
