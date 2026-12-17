---
worth: later
where: crates/flectar-mail-core/src/lib.rs (stored_attachment), crates/flectar-mail-core/src/mime/mod.rs (AttachmentBytes)
added: 2026-12-05
---
# Two rules decide if a text attachment has an original

`stored_attachment` decides in SQL from the stored `mime_type` if the cache must have a `.original` file. A NULL type
counts as text. `AttachmentBytes::new` writes the original only when mail-parser read the part as text. The two rules
do not always agree:

- A part with a Content-Type that is not valid can have a NULL `mime_type` but be binary for mail-parser. Each save then
  reads the message again, and fails when the message is not available.
- The Gmail path that reads the full message stores a NULL type as `application/octet-stream`, but mail-parser reads a
  part with no Content-Type as text. The first save gives the original, and the next saves give the cached UTF-8 file.
- A version before 2026-12-05 can have cached a winmail.dat with no Content-Type as UTF-8 text, with no `.original`. The
  app then records that it holds no files, and does not list them. This is rare, and upstream does the same.
- A version from 2026-12-05 or later can have cached a very large winmail.dat with no Content-Type as UTF-8 text, with
  its `.original`. The UTF-8 copy can be three times as large as the file. If it is larger than
  `MAX_CACHED_MESSAGE_BYTES`, `attachment_file` cannot read it, and `.original` does not replace it. The app then records
  that the file holds no files, and does not try again. `.original` stays on the disk. To correct this, compare the
  length of the copy with the length of the UTF-8 form first, and read the copy with that limit.
- An attachment id can be used again. An old `.original` beside it can then give the bytes of a different file.

Use one source for the decision: for example, the fetch records that it wrote an original. Remove an old `.original`
when a fetch gives none. Then also correct the docs of `AttachmentBytes`: `original` is `Some` only when the parser
changed text to UTF-8. When it is `None`, `bytes` are the bytes of the sender, as the `From<Vec<u8>>` downloads of JMAP
and the Gmail API give them.
