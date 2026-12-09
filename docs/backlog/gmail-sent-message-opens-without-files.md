---
worth: later
where: crates/flectar-mail-core/src/sync/gmail.rs (finalize_sent_draft), crates/flectar-mail-core/tests/gmail_attachment_search.rs (the `offer` asserts)
added: 2026-12-09
---
# A Gmail message sent with files opens with no files

When the user sends a Gmail draft with files, the sent message keeps its paperclip and `has:attachment` finds it. But
the open message shows no files. `finalize_sent_draft` writes no `attachments` rows, and
`take_draft_attachment_paths` removes the `draft_attachments` rows. Thus the list and the open message disagree.

A fix that read the sent body again from Gmail (`fetch_body_again`) was reverted. With `require_encryption`, the copy on
Gmail is PGP/MIME, and the second read replaced the plaintext with `encrypted.asc`.

Choose one:

- Write `attachments` rows (`is_inline = 0`, filename, mime type) from the `draft_attachments` rows before
  `take_draft_attachment_paths` removes them. A row also needs the Gmail part id before the user can download the file.
- Read the body again only when the send was not encrypted. Use the same policy as `protect_draft`.

The e2e test `gmail_mail_with_files_stays_found_by_has_attachment` and the unit test
`a_message_sent_from_flectar_keeps_its_paperclip` pin 0 files for the sent message. Change them to the number of files
with the fix.
