---
worth: maybe
where: crates/flectar-mail-core/src/sync/engine.rs (`search_server`)
added: 2026-12-27
---
# A match that moves between two pages of an IMAP search can be missed

Each page keeps the UID that the next page starts below in each folder. A message gets a higher UID in the folder where
it goes. If a match that no page gave yet moves to a folder that has such a UID, no later page gives it.

The agent moves only messages that it got, so the user or a different program must do this during the search. The
search of the app window has the same limit, and it is older than the tool. A new search finds the message.

This is from a read of the code only. No test confirms it.
