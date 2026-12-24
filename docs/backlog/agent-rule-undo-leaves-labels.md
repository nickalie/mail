---
worth: yes
where: crates/flectar-mail-core/src/agents.rs:291
added: 2026-12-24
---
# The undo of an agent rule run leaves the labels on after a refusal in part

The failure on a JMAP account:

1. A folder takes mail but does not let it out (`can_add_mail = 1`, `can_remove_mail = 0`).
2. An agent runs a rule on unread mail. The rule adds a label, marks the mail as read, and moves it to that folder.
3. The actions reach the server. Then the user takes back the entry in the activity log of agents.
4. The mail is unread again, but `can_refile` refuses the undo of the move. The label stays on the mail.

`undo_actions` gives `NotAllowed` if it takes back only some of the actions. The `?` in `take_back` then returns before
the loop that takes labels back. The entry stays undone, so the user cannot try again. The user sees an error and can
remove the label by hand. If `undo_actions` takes back none of the actions, it gives `false` and the label comes off.

In `take_back`, keep a `NotAllowed` error of `undo_actions`, run the label loop, and then return the error. Add a
test for the steps above, with a folder that lets the user change labels.

The merge of upstream at c4862f93e causes this. The review of that merge read the code and ran no test for it.
