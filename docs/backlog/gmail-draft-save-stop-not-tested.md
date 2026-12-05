---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:4030
added: 2026-12-05
---
# No test runs the Gmail save that stops for a change in another app

A test covers `agent_draft_replaced`, but not the early return in `save_remote_draft` that uses it. The Gmail API
address is a constant there. A test against a local Gmail server can cover it.
