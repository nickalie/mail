---
worth: yes
where: src/agents/tools.rs:149
added: 2026-12-05
---
# The description of `update_draft` does not name the limit for Trash and Spam

An agent cannot change its draft after the user moves it to Trash or Spam. The text of the refusal says this, but the
description of the tool does not. The effect is one refused call.
