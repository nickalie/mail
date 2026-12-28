---
worth: maybe
where: crates/flectar-mail-core/src/sync/exchange/search.rs (`find`)
added: 2026-12-28
---
# Very many hidden matches in two days make the Graph search of an agent fail

One `$search` of Microsoft Graph gives at most 1,000 messages. `find` then searches the mail before the oldest day that
it got. If 1,000 or more matches are within about two days, that day does not change, and the search cannot go on. If
the page has no new message, `find` returns an error.

`find` passes over the matches in folders that are hidden from the agent, but it counts them in `at.position`. A
possible failure: a hidden folder gets 1,000 messages with the same word in two days. An agent searches for that word.
The answer has the reason `failed` for the account, and each next page fails again. The matches of that page that are
kept here do not come either. The answer gives no message, name or count of the hidden folder.

The reason `failed` is correct, because older mail stays without a search. Thus do not end the search as complete. To
correct it, give the matches that `find` has before the error. Then continue with the day before, and tell that the
search is not complete. The search of the app window has the same limit when all matches of the page are kept here.

This is from a read of the code only. No test confirms it.
