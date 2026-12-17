---
worth: yes
where: crates/flectar-mail-core/src/queue/mod.rs:1580
added: 2026-12-17
---
# No test retries a send that waits for the Graph permission without Allow

`send_action` clears `needsSendPermission` (`graph_sends::stop_waiting`) at the start of each attempt. Each test in
`graph_send_tests.rs` that retries a flagged send calls `allow_sending_through_graph` first, and `release` clears
the flag there. If `stop_waiting` breaks, a send that then fails for a different reason stays "waiting for
permission", and no test finds it.

Add a test: let a send wait, `make_due` it, turn SMTP on or answer with a Graph 500, run `send_due`, and assert that
the payload has no `needsSendPermission`. Also assert that `decline_sending_through_graph` does not change that send.
