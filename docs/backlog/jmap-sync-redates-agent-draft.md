---
worth: yes
where: crates/flectar-mail-core/src/jmap/sync.rs:1815
added: 2026-12-04
---
# An agent possibly cannot change its JMAP draft after a sync

`agent_drafts::unchanged` compares `messages.date` with `agent_drafts.saved_at`. The JMAP sync writes the
`receivedAt` of the Email, in seconds, to `date` when it updates a stored message. The local save of an agent sets
`date` in milliseconds. Thus, after a sync of the same Email, the two values are possibly different, and
`update_draft` refuses the draft of the agent with "Agents can change only their own drafts".

The Gmail sync had the same fault. It now calls `repo::agent_drafts::redate` when it stores the same Gmail message
again. Find out if the JMAP sync keeps the same Email id for an uploaded draft. If it does, call `redate` in the
same way. Add a test in `crates/flectar-mail-core/src/jmap/sync_tests.rs` that records an agent draft, stores the
uploaded Email, and expects `unchanged`.

This is from a read of the code only. No test confirms it.
