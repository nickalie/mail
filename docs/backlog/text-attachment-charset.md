---
worth: later
where: crates/flectar-mail-core/src/mime/mod.rs (AttachmentBytes)
added: 2026-12-05
---
# Text attachments stay in UTF-8 outside of a save

Download and `save_attachment` give the bytes of the sender. These cases still use the text in UTF-8:

- A forward and a draft of another device attach it. A `text/xml` file that declares `encoding="windows-1251"` then has
  a declaration that is not correct. Use `Core::original_attachment` there.
- The preview and the text search show U+FFFD when the part declares no charset.
- Download saves it when an older version cached the file and the app cannot read the message again.
