---
worth: yes
where: crates/flectar-mail-core/src/draft_files.rs:254
added: 2026-12-09
---
# No test for a draft with synced files and staged files together

Three parts stop the list and the reader from showing the files of a draft two times:

- the `NOT EXISTS` checks in `SUMMARY_SELECT` (`threads.rs`),
- the `COALESCE` and `NULLIF` choice in `MESSAGE_SUMMARY_SELECT` (`threads.rs`),
- `retain(is_inline)` in `Core::show_draft_files` (`draft_files.rs`).

A full Gmail body fetch of a draft makes this state. No test makes it: the unit tests use `save_draft`, which deletes
the synced rows, and the Gmail test server gives no parts. If someone removes one of these parts, all tests pass.

Add a unit test in `draft_files.rs`: save a draft with two staged files, then insert two attachment rows that are not
inline for the same message. The list of messages and the list of conversations must give the first staged file and a
count of 2. The reader must list only the staged files, with negative ids.
