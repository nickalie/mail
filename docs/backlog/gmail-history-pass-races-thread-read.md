---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:3950
added: 2026-12-17
---
# The Gmail history pass can race the read of a thread

The reader (`hydrate_thread`) stores a whole thread with `complete_threads = true`, and deletes the local messages
that its list does not have. The history pass of the actor also stores threads, but it does not hold
`GmailApi::threads`.

A possible failure: the reader asks for a thread, and Gmail answers slowly. A new reply arrives, and the history pass
stores it. Then the reader stores its older list and deletes the new reply here. The history id is already after the
reply, so the reply stays missing here until the thread changes again on Gmail. The loss is local only. This is not
the same race as `gmail-send-races-thread-read.md`.

To correct it, hold `GmailApi::threads` in the history pass from the thread reads until `store_resources` ends. A
test needs the held read of the Gmail stub (`Gmail::held`).

This is from a read of the code only. No test confirms it.
