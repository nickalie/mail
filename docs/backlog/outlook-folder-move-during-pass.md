---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/mod.rs:457
added: 2026-12-17
---
# A folder change during an Outlook pass deletes the Outlook rule

`outlook_context` reads the target folders of the rules before the plan transaction, and then sends Graph requests.
If the user moves a linked rule to a new folder in that time, `render` returns `Err(Folder)` and the fate is `Goes`.
The pass deletes the Outlook item and logs `Removed` with a wrong folder reason. Another device can then delete its
copy and later import it again without its Show in tabs. The Gmail context loads in the same database write as the
plan, so Gmail does not have this gap.

Possible fix: in the plan transaction, read `target_folders` again. If it names a local folder that the pass did not
look up, stop the pass before the plan, so that the next pass runs with the new folder ids.
