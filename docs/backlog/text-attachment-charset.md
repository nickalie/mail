---
worth: yes
where: crates/flectar-mail-core/src/mime/mod.rs (extract_attachment, decode_attachment_section)
added: 2026-12-05
---
# A saved text attachment is in UTF-8, not in the charset of its sender

The mail parser changes text parts to UTF-8, and the app saves that text. Thus a `text/xml` file that declares
`encoding="windows-1251"` has a declaration that is not correct. Text with no charset in its part can have U+FFFD.
This applies to Download and to `save_attachment`, for IMAP, POP3 and imported mail. It also applies to Gmail messages
that the app reads whole, and to JMAP files that have no `jmap_blob_id`. PDF files and other binary files are correct.

Fix: undo only the transfer encoding. The preview and the text search then must know the charset of the file. Do not
add a database migration in the fork, because `upstream/main` uses the next number. Fix this upstream.
