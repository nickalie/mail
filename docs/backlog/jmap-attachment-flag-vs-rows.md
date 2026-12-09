---
worth: later
where: crates/flectar-mail-core/src/jmap/sync.rs (persist_attachment_parts, header upsert), crates/flectar-mail-core/src/db/repo/messages.rs (repair_attachment_flags)
added: 2026-12-08
---
# The JMAP flag and the JMAP file rows can disagree for `inline; filename=...` parts

`persist_attachment_parts` now gives `is_inline = 0` to an `inline; filename=...` part without a Content-ID. The JMAP
flag is still the `hasAttachment` of the server, which RFC 8621 lets a server set to false for such a part. Then:

- The file chip and `attachment_total` (rows with `is_inline = 0`) show a file, but the paperclip, `attachment_count`
  and `has:attachment` (the flag) do not.
- `repair_attachment_flags` does not check the provider. It sets the flag to 1 at each store open, and the next JMAP
  change of the email writes 0 again. The paperclip comes and goes.

Nobody examined Stalwart or Fastmail for this case. Choose one: keep the JMAP flag the same as the rows
(`MAX(server flag, EXISTS(is_inline = 0 rows))` where the rows are written and in the header upsert), and record that
the decision "the paperclip stays the server's call" changed. Or skip JMAP messages in the repair.
