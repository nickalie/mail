---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:1184
added: 2026-12-17
---
# `arrange` puts rules that have no agreed place in Outlook's order, not at their place here

Two cases of the same cause:

- First merge: each link has `sequence: None`, so `agreed` is empty and `rearranged` fills all synced slots in
  Outlook's order. Local [A, B] with Outlook [C (1), B' (2)], B' == B, becomes [A, C, B]: the imported rule C goes
  before B. Design 3.3 step 7 puts new imported rules after the account's current rules. The log does not show the
  move of B, and the pass writes this order to Outlook.
- A new local rule (a `Write::Create`) is not part of `local_moved`. When Outlook also changed the order, the
  "Outlook's order holds" branch appends the new rules after all synced rules (`server_order ++ new_order`). A rule
  that the user put in the middle goes to the bottom here and on Outlook, with no log entry for it.

Possible fix: treat `Origin::Merged` links as agreed at their local place on the first merge, and add the imported
rules after them in server order. In the Outlook-wins branch, merge the new rules into Outlook's order by their local
neighbours, and give their creates the matching `sequence` through `sequences`.
