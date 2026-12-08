---
worth: later
where: crates/flectar-mail-core/src/sync/gmail.rs (finalize_sent_draft), crates/flectar-mail-core/src/mail_security.rs (Gpg::protect)
added: 2026-12-08
---
# A sent Gmail message with files and mail security does not show its files correctly

A Gmail draft with files that goes out encrypted keeps the plaintext body of the draft in Sent, but it shows no files.
The send removes the staged files, and the app does not read the sent copy from Gmail again, because no read decrypts
the `multipart/encrypted` copy. A read would replace the plaintext with `encrypted.asc`.

A draft with files that goes out signed only is read again from Gmail's copy. Its files show, but the detached
`signature.asc` part of `multipart/signed` also shows as a file.

Possible fix: make the attachment rows of the sent message from the parts of the MIME that the send built, before the
staged files are removed, for an encrypted send. Do not show the `signature.asc` part of a signed message as a file.
