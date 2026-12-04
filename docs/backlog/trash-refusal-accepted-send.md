---
worth: yes
where: crates/flectar-mail-core/src/lib.rs:6123
added: 2026-12-04
---
# Trash tells the user to cancel a send that the server accepted

Trash refuses a message in **Scheduled**. The text is "… while it sends" only when the send has the state
`inflight`. A `pending` send that has `jmapSubmissionAccepted` (see `SEND_TAKEN` in
`crates/flectar-mail-core/src/db/repo/actions.rs`) gets "… Cancel send first". The JMAP server already accepted
that send, and **Cancel send** replies "This message is no longer scheduled". The state stops when the filing step
of the send succeeds. No mail is lost.

`delete_draft` already treats `inflight`, or `pending` with `SEND_TAKEN`, as a send in progress. Use the same rule
here, for example with a flag on `ScheduledSend`. Then the comment above the check is true. Add a test in
`crates/flectar-mail-core/tests/scheduled_send.rs` that sets `jmapSubmissionAccepted` and expects the "while it
sends" text. No test covers that text now.
