---
worth: yes
where: crates/flectar-mail-core/src/server_rules.rs:757
added: 2026-12-18
---
# Agents read that the server runs the rules of an account with the sync turned off

When the user turns the sync of rules off, `put_remote` stores `Runs` in place of `Allow`, with no rule in
`on_server` or `here`. This hides the Allow notice in Settings → Rules. But `list_rules` then tells an agent "its
server runs the rules it can", and for each rule "Flectar Mail has not put it on the server yet". The rules run in
the app, and no push comes. Only the words for the agent are wrong.

Let `server_state` and `place` in `src/agents/server/rules.rs` use the words for "its rules run in the app" for an
account with the mark `rules-sync-off:<id>`. Add an agent test for such an account.
