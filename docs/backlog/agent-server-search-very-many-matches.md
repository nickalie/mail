---
worth: maybe
where: crates/flectar-mail-core/src/agent_server_search.rs
added: 2026-12-26
---
# A server search with more than 32,766 local matches fails for all accounts

When no folder of an IMAP account is hidden from the agent, a page has no limit for matches on this device. If a folder
has no new matches, `search_server` then gives each match that is on this device. The ids go to
`get_message_summaries` and `get_summaries`, which bind one variable for each id. SQLite permits 32,766 variables.

A possible failure: an IMAP account keeps 40,000 messages here, and an agent searches for a very common word. The
statement fails with a `CoreError`. `try_join_all` then drops the results of the other accounts too. The variable
limit is older than the tool. The app window has the same limit.

Below that number the cost is high: each later page reads the summaries of all messages that wait.

To correct it, put the ids in the statement as `found_messages` does. Change an error of one account to
`ServerSearchProblem::Failed`.
