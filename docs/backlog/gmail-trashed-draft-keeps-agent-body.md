---
worth: no
where: crates/flectar-mail-core/src/sync/gmail.rs:4030
added: 2026-12-05
---
# A Gmail draft from Trash can show the old headers with a later text of the agent

If Gmail has the draft of an agent in Trash or Spam, `save_remote_draft` stops the save of the agent. The message
keeps its Gmail id. The next sync writes the headers from Gmail, but keeps the local body and files of the stopped save.

The user sees this only after three steps:

1. The user moves the draft to Trash in another app.
2. The agent saves the draft before the next sync.
3. The user takes the draft out of Trash.

No text of the user gets lost. To correct it, get the body from Gmail again when the save stops.

This is from a read of the code only. No test confirms it.
