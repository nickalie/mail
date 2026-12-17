---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/mod.rs:629
added: 2026-12-17
---
# A refused move-only PATCH is sent again on each pass, with no log entry

In `rule_sync::write`, the `Updated::Refused` arm operates only for a content change (`synced.is_some()`). A move
alone (`synced: None`, fields `{"sequence": n}`) that Outlook refuses goes to the empty arm. The link keeps
`sequence = old` and `moving = Some(n)`, so each subsequent pass sends the same PATCH again and uses one of the 50
writes. The app shows the planned order, but Outlook runs the rule at its old place. The user gets no
`MoveRefused` entry. When `place` adds `sequence` to a content PATCH that Outlook refuses, the move is lost too.

It is not known if Graph refuses a `sequence` PATCH on a rule that it accepts otherwise.

Possible fix: when the refused fields hold `sequence`, log `SyncEvent::MoveRefused`, clear `link.moving`, and put
the local rules back into Outlook's order, as the `sequences()` refusal path in `arrange` does.
