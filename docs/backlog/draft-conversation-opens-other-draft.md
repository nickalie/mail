---
worth: yes
where: src/mail.rs:1786
added: 2026-12-04
---
# A conversation with two drafts can open the draft from the other list

The default grouping is by conversation. `load_draft` in `src/mail.rs` opens the newest draft of the conversation. It
does not look at the list that the row is in.

A conversation has two reply drafts, and only the newer one is in Trash. The conversation shows in Drafts because of
the older draft. "Continue editing" from that row opens the draft in Trash. The same fault occurs from Trash when the
newer draft is in Drafts, and from Drafts when the newer draft waits in Scheduled.

Give `load_draft` the list of the row. Then open the newest draft that this list holds.
