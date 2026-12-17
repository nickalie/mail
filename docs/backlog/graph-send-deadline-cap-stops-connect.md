---
worth: yes
where: crates/flectar-mail-core/src/graph.rs:303
added: 2026-12-17
---
# A Graph send near its deadline can be "may have gone out" when it never connected

`graph::send_mime` sets the total request timeout to the smaller of `SEND_MIME_TIMEOUT` and the time left before the
deadline of the message. When less time is left than the connect timeout (10 s), the total timeout can fire while DNS,
TCP or TLS setup is not complete. reqwest then gives a timeout error with `is_connect()` false, and the code returns
`SendUncertain`. The queue then calls `fail_uncertain`: the synced send becomes `FAILED`/`MAYBE_SENT`, and the user must
check Sent, but Graph got no byte. It does not cause a duplicate. Only synced scheduled sends have a deadline.

The doc of `send_mime` says that only a connection that never opened is a network failure. A connection that is still
opening at the deadline is also `SendUncertain`, so the doc is not correct.

Fix: after `before_send`, return the `CoreError::Network` "time ended" error when the time left is not more than the
connect timeout plus a margin (for example 15 s). Make the margin a constant that is shorter under `cfg(test)`, and
change the second half of `a_graph_send_keeps_to_the_deadline_of_the_message`. Then correct the doc of `send_mime`.
