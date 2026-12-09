---
worth: later
where: crates/flectar-mail-core/tests/support/gmail.rs (the `("GET", ["messages"])` route)
added: 2026-12-09
---
# The local Gmail server gives all messages to each `messages.list` query

Before each send, `send_remote_draft` calls `find_sent_by_message_id`, which lists messages with
`q=rfc822msgid:<id>`. The `("GET", ["messages"])` route of the local Gmail server ignores `q` and gives all messages.
The `("POST", ["drafts", "send"])` route adds the `SENT` label. Thus in a test that sends two times, the second send
can find the first sent message, and the test can pass for the wrong reason.

No current test sends two times. Before such a test, filter on `q=rfc822msgid:`: give only the messages whose
Message-ID is equal to the decoded value (for example `mail_parser`'s `message_id()`).
