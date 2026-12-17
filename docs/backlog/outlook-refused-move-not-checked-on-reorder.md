---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:1095
added: 2026-12-17
---
# A move of Outlook rules that Outlook can't run is refused only by the next pass

Design 3.6 refuses a local move of synced Outlook rules when the move needs a read-only Outlook rule to move. In
this part, only the sync pass finds such a move: the move first shows on this device, then the pass (1.5 s later)
puts the rules back in Outlook's order and logs `MoveRefused` with the name of the read-only rule. `reorder_rules`
and the MCP tool `reorder_agent_rules` accept the move.

With the slot model of task #144, only ties or no free `sequence` between two read-only rules cause a refusal. A move
of the synced rules among their own places never needs one.

Possible fix: a check in `rules::check`-style for a reorder, from the state (`links[].sequence`,
`readOnly[].item.sequence`), that refuses the move before it is saved, with the same text.

Note for this fix: the doc of `Link::sequence` (`state.rs:74`) and the first sentence of the `arrange` doc say that
`sequence` is the place on which the two sides last agreed. Since the `moving` field came, `sequence` is the place of
the rule on Outlook at the last pass that placed it. While `moving` is set, the agreed place is `moving`, so a check
must use `moving.or(sequence)`. Correct the two docs with this fix.
