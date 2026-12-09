---
worth: later
where: crates/flectar-mail-core/src/db/repo/messages.rs (repair_attachment_flags), crates/flectar-mail-core/tests/gmail_attachment_search.rs (the `notes` asserts)
added: 2026-12-09
---
# The store-open repair skips Gmail drafts from other apps

`repair_attachment_flags` skips all drafts (`is_draft = 0`). Its comment says that a draft keeps the flag that its
composer gave it. But a Gmail draft from another app has no composer in Flectar Mail. It has file rows from Gmail
(`is_inline = 0`). The Gmail sync in `store_resources` sets the flag on drafts too (`MAX(has_attachments, ?18,
EXISTS(...))`). Thus such a draft with a flag of 0 shows its files when opened, but no paperclip, until the next sync of
its thread.

The e2e test `gmail_mail_with_files_stays_found_by_has_attachment` pins this state for `notes` after the restart. Its
comment says that a draft gets its flag from the composer.

Choose one:

- Remove `AND is_draft = 0` from the repair. A draft that the composer saved has no `attachments` rows with
  `is_inline = 0`, thus the repair does not change it. Then the test expects `(true, 1)` for `notes` and finds it with
  `has:attachment`.
- Keep the exclusion, and change the comment of the repair and of the test: the repair skips all drafts, also drafts
  from other apps, until their next sync.
