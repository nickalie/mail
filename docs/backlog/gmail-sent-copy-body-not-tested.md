---
worth: yes
where: crates/flectar-mail-core/tests/gmail_sent_protected.rs, crates/flectar-mail-core/src/sync/gmail.rs (finalize_sent_draft)
added: 2026-12-09
---
# The test of the protected Gmail sent copy checks only the first open

`gmail_sent_copy` covers a plain send with and without files. `gmail_sent_protected` covers a signed or encrypted
send with a file, but it has these gaps:

- It opens each message from Sent one time, immediately after the send, and does not check `body_state`. If a
  change marks a protected send to be read again from Gmail, the test still passes, but a short time later Sent shows
  `encrypted.asc` or `signature.asc`. Assert `body_state == "cached"`, then `sync`, open each message again and do the
  checks again. Also assert that no `format=full` request for `secret` or `signed` went to the server, as
  `gmail_sent_copy` does for `thanks`.
- No test sends a signed or encrypted draft without files. Optionally, add one.
