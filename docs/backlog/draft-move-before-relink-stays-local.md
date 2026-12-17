---
worth: no
where: crates/flectar-mail-core/src/sync/mod.rs:39
added: 2026-12-04
---
# A draft move before the first IMAP sync stays on this device

JMAP uploads a draft, and then the account changes to IMAP. Until the first sync of Drafts, the draft has no
server identity, and `is_local_only_draft` reports it as local-only. A move in that time does not change the server.
The next sync puts the draft back in Drafts with its UID, and then a move works. No data is lost.

Do not add a server lookup for this case. It must then tell a missing copy or mailbox from a temporary refusal.
That code is larger than the fault.
