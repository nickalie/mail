---
worth: yes
where: crates/flectar-mail-core/src/lib.rs (Core::utf8_attachment)
added: 2026-12-05
---
# Some text attachments have no charset

The preview and the text search read a text attachment in `attachments.charset`. JMAP blobs and Gmail attachments
have no charset there. Thus a `text/csv; charset=windows-1251` file from such an account shows U+FFFD, as before.
Request `BodyProperty::Charset` in the JMAP list, and keep the charset of the part in the Gmail rows.
