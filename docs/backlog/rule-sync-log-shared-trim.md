---
worth: yes
where: crates/flectar-mail-core/src/db/repo/agent_activity.rs:155
added: 2026-12-17
---
# The sync log and the agents' log share one cap

`record_noted` keeps the newest 500 rows of all tools together. Each MCP tool call records a row. Thus approximately
500 agent calls remove all `rules-sync` rows, with their notes and their Undo, before the one-week window ends.

Trim each log separately: keep the newest rows where `tool != 'rules-sync'`, and separately the newest rows where
`tool = 'rules-sync'`. This trim is older than Settings → Rules shows the sync log.
