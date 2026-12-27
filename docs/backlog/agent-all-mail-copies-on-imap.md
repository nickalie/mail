---
worth: yes
where: crates/flectar-mail-core/src/db/repo/messages.rs (`DECIDES_FOR_AGENTS`)
added: 2026-12-27
---
# A stored All Mail copy on IMAP can show agents mail of a hidden folder

An IMAP message has one folder in the database. The sync does not store All Mail, but a search on the server does. If a
search finds a message in All Mail first, the message is stored there, and nothing shows that a different folder also has
it.

A possible failure: the user searches the server of an IMAP account in the app window. The match is an old message of
the folder "Private", and it is stored in All Mail. "Private" is hidden from agents, and All Mail is not. Then
`search_messages` and `read_message` give the message to an agent. The same occurs if an agent finds the message while
"Private" is not hidden, and the user hides it later.

`search_mail_server` does not give such a copy: `without_copies_of_hidden_mail` in `agent_server_search.rs` leaves out All
Mail while it can repeat hidden mail. To correct the other tools, use the same rule for the folders that all tools can
read (`Scope` in `src/agents/server.rs`). Examine what `list_folders`, the moves and the coverage do then.

This is from a read of the code only. No test confirms it.
