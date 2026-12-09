---
worth: later
where: crates/flectar-mail-core/src/mime/mod.rs (part_is_inline), crates/flectar-mail-core/src/sync/gmail.rs (payload_has_file_attachments)
added: 2026-12-08
---
# The comments of the file rule state more than the code does

- The doc comment of `part_is_inline` still says: "An explicit disposition is authoritative". For `inline`, the
  Content-ID and the file name now decide. Only `attachment` is authoritative.
- The doc comments of `part_is_inline` and `payload_has_file_attachments` say that the rule also decides the files of
  the open message. The open message uses `AttachmentMeta::is_file` (`models.rs`), which also lists named inline
  images with a Content-ID and embedded messages. Remove "the files of the open message", or say what the open message
  also shows.
