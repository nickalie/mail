---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/merge.rs:417
added: 2026-12-17
---
# An Outlook rule that is off and that an edit makes inexpressible goes without a log entry

In `plan`, the arm `Some(rule) if !rule.enabled` of the `Fate::Goes` branch is for Gmail, where a rule that is off
loses its filter. Outlook keeps a rule that is off. If an edit makes an Outlook rule that is off into one that
Outlook can't run (for example, a Star action), the pass deletes the Outlook item, but the log gets no
`SyncEvent::Removed` entry. A rule that is on gets the entry for the same edit.

Possible fix: limit the arm to Gmail, `Some(rule) if !rule.enabled && !side.edits_in_place()`, so that Outlook rules
go to the `Removed` arm.
