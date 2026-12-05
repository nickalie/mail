---
worth: later
where: crates/flectar-mail-core/src/lib.rs (Core::get_attachment)
added: 2026-12-05
---
# Old cached text attachments are in UTF-8

Before 2026-12-05, the app kept a text attachment of IMAP, POP3 and imported mail in UTF-8, not in the charset of its
sender. Files that were in the cache at that time stay in UTF-8, and a save gives that copy. A migration can clear
`file_path` of these rows where the kept message or the IMAP section is available.
