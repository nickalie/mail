---
worth: yes
where: crates/flectar-mail-core/tests/support/gmail.rs (GET messages)
added: 2026-12-08
---
# The Gmail test server ignores the query of a message list

The `GET messages` branch of the test server gives all messages and ignores `q`. `find_sent_by_message_id` asks for
`q=rfc822msgid:<id>` and takes the first message with SENT. A sent draft now keeps its SENT label on the server. Thus,
after one send through one server, a second send gets the first message: the app records the wrong Gmail id for the
second draft and does not call `drafts/send`. No test sends two times through one server now.

In the `GET messages` branch, when `q` is `rfc822msgid:<id>`, decode the query and give only the messages with that
Message-ID. Else give all messages, as now.
