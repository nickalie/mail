---
worth: later
where: crates/flectar-mail-core/src/sync/gmail.rs (finalize_sent_draft, the comment of the has_attachments update in store_resources), crates/flectar-mail-core/src/mail_security.rs (protect_draft)
added: 2026-12-08
---
# An encrypted Gmail send with files shows its ciphertext after the second body read

When a Gmail draft had files in `draft_attachments`, `finalize_sent_draft` calls `repo::messages::fetch_body_again`.
The next body read then writes the file rows from the copy that Gmail holds.

When the send policy has `require_encryption`, that copy is PGP/MIME (`multipart/encrypted`). Gmail sync cannot
decrypt it. Thus the second read writes a body with no text and no HTML, and one file row, `encrypted.asc`. The snippet
and the search index lose the text. Before the second read, the sent message showed the plaintext with no files.

A received encrypted message shows the same way, and `hydrate_thread` can already replace the sent body on a later
read of the thread. But the second read makes it occur on each encrypted send with files.

Choose one:

- Do not call `fetch_body_again` when the send was encrypted. Use the same policy as `protect_draft`: the
  `mailSecurity` of the pending `send` action, else the account settings. The sent message then keeps its plaintext
  and its flag, but shows no files.
- Write `attachments` rows (`is_inline = 0`, filename, mime type) from the `draft_attachments` rows before
  `take_draft_attachment_paths` removes them. Then no second read is necessary. A row also needs the Gmail part id
  before the user can download the file.

With either choice, also change the comment of the `has_attachments = MAX(...)` update in `store_resources`. It says
that a message sent from Flectar keeps its flag without file rows. Since `finalize_sent_draft` queues a second read,
that state stays only until the read writes the rows.
