---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/gmail.rs:714
added: 2026-12-17
---
# No test covers the round-trip check of rule parse or the fields of the rule digest

Two safety checks of the rule mapping have no test that fails when they break:

- The round-trip check `canonical(render(rule)) == canonical(item)` in `gmail::parse` (`gmail.rs:714`) and
  `outlook::parse` (`outlook.rs:507`). No test gets to the `Ok(_)` branch, because earlier code refuses each
  read-only case. If that branch became `Ok(_) => Ok(rule)`, all tests would pass. Add one case for each provider
  whose rule renders to a different canonical item, and assert that it is read-only. For Outlook,
  `item(json!({ "subjectContains": [" Invoice"] }), read)` in `inbox_rules_that_rules_cant_express_are_read_only` does
  this.
- The fields of `digest` (`gmail.rs:792`, `outlook.rs:540`). The Gmail test changes only a condition value
  (`gmail_tests.rs:329`) and the Outlook test changes only the name (`outlook_tests.rs:288`). If `actions` or
  `matchAll` disappeared from the digest, a local edit from Archive to Trash would look unchanged and the merge could
  replace it with the server version. Assert that the digest changes with the actions and with `match_all`, and for
  Outlook also with `enabled` and `stop`.
