---
worth: yes
where: crates/flectar-mail-core/src/db/repo/agent_drafts.rs:111
added: 2026-12-05
---
# No test covers the rule that a sent message is not a draft of an agent

The last step of `an_agent_keeps_its_draft_only_until_someone_else_saves_it` sets `is_draft = 0` and expects that
`unchanged` is false. The steps before it leave the draft in Trash, thus `unchanged` is already false. The test also
passes without the condition `m.is_draft = 1`.

Before the last step, put the draft back in its first folder and assert that `unchanged` is true.
