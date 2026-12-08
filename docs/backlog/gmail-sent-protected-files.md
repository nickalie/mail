---
worth: later
where: crates/flectar-mail-core/src/sync/gmail.rs (send_draft_as_is, finalize_sent_draft, payload_has_file_attachments)
added: 2026-12-08
---
# Some protected Gmail sends with files do not show their files correctly in Sent

A Gmail send that encrypts its MIME keeps the plaintext MIME that it built as the sent copy, with its files. Other sends
with files read the sent copy again from Gmail. These gaps stay:

- A draft that another device of the user scheduled goes out as Gmail keeps it (`send_draft_as_is`). This device did
  not build its MIME, so the sent copy is read again from Gmail. If the other device encrypted the draft, that copy is
  `multipart/encrypted`: Sent shows `encrypted.asc` in place of the body and the files.
- A draft with files that goes out signed only is read again from Gmail's copy. Its files show, but the detached
  `signature.asc` part of `multipart/signed` also shows as a file.
- The metadata sync of a Gmail message sets `has_attachments` from the metadata payload. The sent copy of an encrypted
  send is not read again, so after that sync its paperclip follows the rule of `payload_has_file_attachments`, which
  the branch `team/has-attachment-flag` changes.

Possible fix: unwrap a protected copy when the body is read (do not show `signature.asc` as a file), or let the shared
schedule carry the plaintext MIME.
