---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:4977
added: 2026-12-18
---
# A long Gmail draft upload stops the reader of the account

The `save_draft` action holds the lock `GmailApi::threads` during all of `save_remote_draft`, also during the HTTP
upload. `hydrate_thread` takes the same lock before it reads a conversation. There is one lock for each account, not
for each conversation. Before the merge of upstream at 318e5461, one request held the lock for 45 s at most. Now
`upload_multipart` gives a large message time to upload at 64 KiB/s, which is about 9 minutes for a message of 34 MiB.

A possible failure: the user saves a draft with a file of 25 MB on a slow connection. Then the user opens a message
that has no cached body, in a different conversation. `run_reader` waits until the upload ends. It does one command at a
time, so the file downloads and the server searches behind that command also wait, and can reach their time limits.
Cached messages open, `prefetch.rs` continues, and no data is lost.

To correct it, use one lock for each Gmail conversation. The upload locks only the conversation of its draft. The
reader locks only the conversation that it reads. A draft with no Gmail conversation needs no lock. Read the Gmail
thread id and take the lock before `prepare_draft`, so that the draft does not change between the two. The fix of
`gmail-send-races-thread-read.md` must use the same lock. A test needs a held upload in the Gmail stub, and a read of
a different conversation that ends before it.

This is from a read of the code only. No test confirms it.
