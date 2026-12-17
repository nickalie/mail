---
worth: no
where: crates/flectar-mail-core/src/sync/gmail.rs:4030
added: 2026-12-05
---
# An agent loses its Gmail draft if the answer to an upload gets lost

Gmail can take an upload of an agent's draft while its answer does not arrive. The upload replaced the message that
this device knows, thus the next try takes it for an edit in another app. The agent then cannot change that draft.

The text that Gmail took stays in Gmail. Text of a later save of the agent that was not uploaded yet can get lost.
This limit is accepted: the code to recover from it is larger than the benefit.
