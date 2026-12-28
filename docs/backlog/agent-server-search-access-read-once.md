---
worth: yes
where: src/agents/server/mail_servers.rs:125
added: 2026-12-26
---
# A server search of an agent uses the access that it read before the wait

`search_mail_server` gets the access and the scope at the start of the call. Then it waits up to 45 seconds for the mail
servers. All filters use the scope of the start, also the last filter.

A possible failure: the user hides a folder, or sets agent access to off, while a slow search runs. The agent still
gets the senders, subjects and previews of the messages in that folder. The next call uses the new access.

To correct it, read `core.get_settings().await?.agent_access` again after `agent_search_servers` returns, before the
cursor is kept. If it is different from the access of the start, return a `Failure` that tells the agent to search
again. `AgentAccess` has `PartialEq`.

This is from a read of the code only. No test confirms it.
