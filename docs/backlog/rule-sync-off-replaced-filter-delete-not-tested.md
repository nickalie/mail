---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/mod.rs:731
added: 2026-12-18
---
# No test stops the delete of a replaced Gmail filter at a switch-off

A pass that replaces an edited Gmail filter creates the new filter, saves, and then deletes the old filter. The save
before the delete stops the pass when the user turned the sync off. No test turns the switch off between these two
writes: `off_during_a_pass` holds the list, or the create of a rule that is not linked yet. If the save stops to
stop the pass, all tests still pass, and the pass sends the DELETE after the switch-off.

Add a test that starts from `merged()`, edits rule A, and calls `off_during_a_pass(&core, &gmail, HOLDS_CREATE)`.
Expect no DELETE, filter `F0` still in `gmail.ids()`, and `state(&core).await` as None.
