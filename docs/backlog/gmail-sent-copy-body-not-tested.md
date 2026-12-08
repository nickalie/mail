---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs (test a_protected_sent_draft_keeps_its_files), crates/flectar-mail-core/tests/gmail_sent_files.rs
added: 2026-12-09
---
# The tests of the Gmail sent copy check the files, not the body

- `a_protected_sent_draft_keeps_its_files` sends only drafts with files. If a change removes or inverts the condition
  that reads the body again only for a draft with files, each plain Gmail send reads its body again, and no test
  fails. Add a cached draft without attachment rows and with `plaintext: None`, and assert that it stays cached and
  is not read again. Optionally, add a protected draft without files.
- `gmail_sent_files` opens the sent message after the body is read again, but checks only the files. If that read
  stores an empty text body, the test passes. After the loop, assert that the text body of the draft still contains
  "The prices and the plan are attached."
