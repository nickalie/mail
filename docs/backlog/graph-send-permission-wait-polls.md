---
worth: yes
where: crates/flectar-mail-core/src/lib.rs:7907
added: 2026-12-17
---
# wait_for_send: the permission wait is open-ended, polls every 250 ms, and the doc does not tell it

The arm `"pending" if needs_permission => {}` of `Core::wait_for_send` keeps waiting while a send waits for the Graph
permission. It sleeps `SEND_STATUS_POLL_INTERVAL` (250 ms) each time, for as long as the user leaves the notice open
(hours or days), and the composer task and `undo.watch` can poll the same action. The doc comment of
`wait_for_send` still says that a failed first attempt is cancelled and returned.

Sleep much longer while `needs_permission` is set, or wait on the bus for the `ActionState` event of the action. Add
the exception to the doc comment.
