---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/merge.rs:673
added: 2026-12-17
---
# The Outlook pass uses Graph behavior that only the test stub confirms

The Outlook pass of the rules sync depends on three points that the Microsoft Graph documents do not state:

- A `PATCH` of `inbox/messageRules/{id}` replaces each complex field (`conditions`, `actions`, `exceptions`) as a
  whole. The pass sends `"exceptions": {}` to remove the exceptions of a rule.
- `sequence` starts at 1, and two rules can have the same value (design R9).
- A `PATCH` with `sequence` alone moves a rule and changes nothing more.

The tests use a Graph stand-in that does this. Before the upstream pull request, run the pass against a real Microsoft
365 test mailbox (needs the user) and correct the pass if Graph does otherwise.
