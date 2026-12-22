---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/merge.rs (fate), crates/flectar-mail-core/src/start_over.rs (rules_that_hold)
added: 2026-12-22
---
# A rule row that does not parse makes the sync delete its server item

`repo::rules::list` writes a warning and skips a rule if its `conditions_json` or `actions_json` does not parse. The
row is still in `mail_rules`, but the callers do not see it.

- In `merge.rs`, `fate` finds no rule for the link and returns `Fate::Goes`, as if the user deleted the rule. The next
  pass then deletes the Gmail filter or the Outlook rule.
- In `start_over.rs`, `rules_that_hold` does not see the rule either. The copy examines only that the text is UTF-8, so
  `taken.whole("mail_rules")` is true. The sync links and the mirror permission stay, and the next pass does the same
  delete.

The trigger is narrow: damage to the store must change the JSON and leave valid UTF-8.

Fix: make the merge know the ids of the rows that `list` skips, and keep the server item of such a rule. In
`rules_that_hold`, also set `changed` if `SELECT count(*) FROM mail_rules` differs from the length of the list. Add a
test for each: set `actions_json` of a linked rule to text that is not JSON, and examine that no server item goes and
that the start over leaves no link.
