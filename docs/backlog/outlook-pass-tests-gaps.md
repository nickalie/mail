---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/outlook_pass_tests.rs:904
added: 2026-12-17
---
# Two branches of the Outlook pass have no test

- `with_the_sync_off_the_rules_go_to_outlook_one_way` sets `rules_sync_outlook = false` and also an empty mirror,
  so `allowed` is false. With the switch on and `allowed` false, the result is the same. Thus the test stays green
  if the gate in `mirror_now` or `syncs` ignores the setting for Outlook. Use a rule that only the one-way push keeps
  on the device (for example a Subject condition): assert `Runs` with `RuleHereWhy::Text` while the switch is off,
  then turn the switch on and assert `Allow`, as `pass_tests.rs` does for Gmail.
- No test answers a `PATCH` with 404. The branch in `rule_sync::write` that drops the link of an edited rule whose
  Outlook rule went (the `Updated::Gone` arm) has no test. If that link drop is lost, the next pass deletes the rule
  that the user edited. Add a 404 mode to the stand-in, and assert that the rule stays here and that the next pass
  makes it again.
