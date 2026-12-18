---
worth: maybe
where: crates/flectar-mail-core/src/jmap/sync.rs
added: 2026-12-18
---
# A JMAP pass can store the server-only unread count for the earlier mail history

If the user changes the mail history during a JMAP pass, that pass can store the count of unread mail "only on the
server" (`folders.server_only_unseen`) for the earlier history. The count of a folder then stays wrong until that
folder changes. No mail is missing.

This existed before the fix of task #186. A possible fix: compare the mail history of the pass with the stored one
where the pass writes the count, as `finish_email_sync` does before it stores the Email state.
