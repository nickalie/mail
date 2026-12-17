---
worth: yes
where: crates/flectar-mail-core/tests/support/gmail.rs:138
added: 2026-12-05
---
# The Gmail test server replaces a draft when the app creates one with the same subject

The id of a draft on the test server is its subject. A `POST drafts` with the subject of an existing draft replaces that
draft, but Gmail creates a second one. Thus no test fails if the app loses the Gmail id of a draft and uploads a copy.

In the `POST` branch, assert that `drafts` does not have the id.
