---
worth: later
where: crates/flectar-mail-core/src/db/repo/messages.rs (repair_attachment_flags), crates/flectar-mail-core/src/mime/mod.rs (add_single, collect_attachments)
added: 2026-12-08
---
# The store-open repair makes an unnamed inline embedded message into a file

Step 1 of `repair_attachment_flags` sets `is_inline = 0` on a cached, non-draft row that has `is_inline = 1`, no
`content_id` and a file name. Its doc comment says that only the old `inline; filename=...` rule gives such a row.
This is not true for a `message/rfc822` part with `Content-Disposition: inline`, no name and no Content-ID (a forward
from mutt, an ARF or NDR report). The IMAP plan and the full parser give only the declared name to `part_is_inline`,
then they store a name from the subject (`<Subject>.eml`). Thus the row is inline and has a file name.

At each store open the repair makes the row a file and sets `has_attachments = 1`. A new parse of the body makes it
inline again. The row also counts in `attachment_total` and in the files that a forward copies.

Skip embedded messages in step 1 (`mime_type LIKE 'message/%'`), or calculate `is_inline` again from the same inputs
that `part_is_inline` gets. Correct the doc comment.
