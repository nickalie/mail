---
worth: yes
where: crates/flectar-mail-core/src/graph_send.rs:170
added: 2026-12-17
---
# No test sends a message with a deadline through `through_graph`

`a_graph_send_keeps_to_the_deadline_of_the_message` calls `graph::send_mime` directly. No other test gives a message a
deadline. `through_graph` has no deadline check of its own now, so the argument `message.deadline` to `send_mime` is
the only thing that makes a Graph send obey the deadline. If `through_graph` passes `None`, all tests still pass, and a
late send can go out after the deadline (the double-send risk of a synced scheduled send).

Add a test in `graph_send_tests.rs` that goes through `submit` on a Graph-preferred account with
`Message { deadline: Some(now_ms() - 1), .. }`. Assert that the result is `CoreError::Network` and that the mock Graph
server got no request.
