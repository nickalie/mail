---
worth: maybe
where: docs/features.md:1965, crates/flectar-mail-core/src/lib.rs, crates/flectar-mail-core/src/agent_server_search.rs:1
added: 2026-12-26
---
# Two texts about the server search of agents say more than the code does

- The user guide says "nothing tells it that a server found other mail". The comment at the top of
  `agent_server_search.rs` says the same. But after five pages with only hidden mail, the answer has no messages and
  has a cursor. An agent can suspect hidden mail from that. Say that the answer never shows such a message or how many
  there are.
- The comment of `search_server_for` says that the mail list does not show what the search found. But the messages are
  stored and indexed as all other mail, and a search of the mail list finds them if the copy here matches. Say that the
  search is not remembered for the mail list.
