---
worth: yes
where: crates/flectar-mail-core/tests/gmail_agent_draft.rs:78
added: 2026-12-05
---
# The test of an agent's Gmail draft can fail at random

`an_agent_changes_its_gmail_draft_until_the_user_does` changes two drafts on the server, and then saves both as the
agent. The first save starts a sync in the background. If that sync stores the move of `invoice` to Trash before the
second save, the second save gets `NotFound` and the test fails. The app is correct in that case.

The sync must do several requests first, thus this is rare. It is from a read of the code only.

Handle one draft at a time: change it on the server, save it as the agent, and sync.
