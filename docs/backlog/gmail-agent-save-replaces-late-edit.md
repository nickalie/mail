---
worth: no
where: crates/flectar-mail-core/src/sync/gmail.rs:4030
added: 2026-12-05
---
# An agent's save can replace a Gmail edit that occurs near its upload

Before it uploads an agent's draft, `save_remote_draft` asks Gmail if the draft changed in another app. Two short
windows stay open:

- The user edits the draft between this check and the upload.
- The upload gets no answer, and the user edits the draft before the next try. The check then takes the edit for the
  agent's own upload. This also applies if Gmail did not take the first upload.

In both cases, the upload replaces the text of the user in Gmail. The Gmail API has no conditional update of a draft.

This is from a read of the code only. No test confirms it.
