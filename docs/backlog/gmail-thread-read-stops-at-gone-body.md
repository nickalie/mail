---
worth: maybe
where: crates/flectar-mail-core/src/sync/gmail.rs:3718
added: 2026-12-17
---
# A Gmail thread read stops at a message that went away

After `hydrate_thread` releases `GmailApi::threads`, it downloads the body of each message and uses `?` on `hydrate`
and `store_hydrated_body`. If the actor replaces a draft message M1 with M2 in this time, the download of M1 gets a
404 or `NotFound`, and the function returns an error. The bodies after M1 are not stored in this pass, and no
`MailUpdated` event goes out. No row is lost. The base had the same window.

To correct it, skip a message whose download or store gives `NotFound`, and continue with the next message.

This is from a read of the code only. No test confirms it.
