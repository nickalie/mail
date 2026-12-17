---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:2488
added: 2026-12-04
---
# Gmail sync writes over the headers of a draft save that waits for upload

`store_resources` updates the subject, the To, Cc and Bcc addresses and the date of a stored message by its
`gm_msgid`. It does not look for a queued `save_draft` action of that message. The JMAP sync has such a guard
(`repo::actions::jmap_reconciliation_guards`).

A possible failure: a draft is uploaded as message M1. The user, or an agent, saves the draft again, with new
addresses or a new subject, and the save waits for upload. The local row still has `gm_msgid` M1. A sync that gets
M1 now writes the old subject and addresses over the new save, but the new body stays. The queued upload then sends
this mix to Gmail. For a draft of an agent, `agent_drafts::redate` then also copies the old date to `saved_at`, so
the mix looks like the save of the agent.

In the branch for a stored message, if the message has a `pending` or `inflight` `save_draft` action, keep the local
subject, addresses and date, and do not call `redate`. Add a test in `crates/flectar-mail-core/src/sync/gmail.rs`
that queues a save, stores the old resource, and expects the new subject.

This is from a read of the code only. No test confirms it.
