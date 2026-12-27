---
worth: maybe
where: crates/flectar-mail-core/src/agent_server_search.rs (`gather`)
added: 2026-12-27
---
# A server search of an agent on JMAP stops after about 2,600 results

A JMAP cursor is a number of results. Results that the agent moved or read can leave the list. Thus each answer goes back
by the number of messages that the agent got, and leaves out those messages.

One call passes at most 5 times 20 pages of 26 results. If the agent got more than 2,600 messages of one search, and all
still match, the call passes only messages that the agent got before. The answer is empty and has a cursor.

An agent gets at most 25 messages in a call. Thus this occurs only after more than 100 calls for one search, and it is
not a usual case. To correct it, let the JMAP query ask for more ids at a time when it goes back.

This is from a read of the code only. No test confirms it.
