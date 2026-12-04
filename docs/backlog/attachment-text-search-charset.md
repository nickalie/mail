---
worth: yes
where: crates/flectar-mail-core/src/files/text_index.rs:65
added: 2026-12-05
---
# Search does not find the text in attachments that are not Unicode

`index_attachment_text` reads an attachment as UTF-8, or as the charset of its byte order mark. If the bytes are not
valid, it does not index the file. Thus a search does not find the text in a `text/csv; charset=windows-1251` file.

JMAP accounts always had this limit. The other accounts have it since attachments keep the bytes that the sender gave
them. Before that, the app changed these files to UTF-8, and a saved file was not correct.

The store does not keep the charset of an attachment. Keep it when the message is read, and use it in
`index_attachment_text`.
