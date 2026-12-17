---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:4919
added: 2026-12-17
---
# A Gmail send can race the read of its thread

The reader stores a whole thread as Gmail listed it, and deletes the local messages that the list does not have. An
upload of a draft holds the lock `GmailApi::threads` until the draft has its Gmail message, so the reader does not
delete the draft. A send does not hold that lock. If the reader asks for the thread before the send, and stores the
list after the send, it deletes the sent message here. It also stores the old draft message again as a new draft.
Until the thread changes again on Gmail, the sent message is missing here and the old draft shows.

To correct it, hold the lock in the `send` action of `apply_action` until `finalize_sent_draft` ends. A test needs the
held read of the Gmail stub (`Gmail::held`) and a send through `drafts.send`.
