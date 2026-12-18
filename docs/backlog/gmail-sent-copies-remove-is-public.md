---
worth: no
where: crates/flectar-mail-core/src/gmail_sent_copies.rs
added: 2026-12-18
---
# `Core::remove_gmail_sent_copies` is public only for a test

Only the integration test `tests/gmail_sent_protected.rs` and the background task call
`Core::remove_gmail_sent_copies`. The app crate does not call it. It keeps all its checks, so a direct call
removes nothing that the task does not remove. Make it `pub(crate)` if the integration test can drive the cleanup
in a different way.
