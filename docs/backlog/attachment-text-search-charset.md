---
worth: yes
where: crates/flectar-mail-core/src/jmap/sync.rs:2394
added: 2026-12-05
---
# JMAP and Gmail text attachments do not keep their charset

The app keeps the charset of a text attachment in `attachments.charset`. It writes the charset when it takes the
file out of a full message or out of an IMAP section. The preview and the text search read the file in that
charset.

A JMAP blob or a Gmail attachment comes from the server as the bytes of the sender, but its row has no charset.
Thus the preview shows U+FFFD for a `text/csv; charset=windows-1251` file, and a search does not find its text.

Request `BodyProperty::Charset` in the JMAP attachment list, and keep it in `persist_attachment_parts`. Keep the
charset of the part in the Gmail attachment rows too.
