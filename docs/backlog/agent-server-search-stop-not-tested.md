---
worth: maybe
where: crates/flectar-mail-core/src/jmap/sync.rs (`body_actor`), crates/flectar-mail-core/src/sync/gmail.rs (`answer_reader_command`), crates/flectar-mail-core/src/sync/exchange.rs (`body_actor`)
added: 2026-12-27
---
# No test examines the stop of a server search on JMAP, Gmail and Outlook

`while_awaited` stops a server search that nobody waits for. The readers of IMAP, Gmail, JMAP and Microsoft Graph use
it. Only IMAP has a test, `a_server_search_stops_when_nobody_waits_for_it`. If the reader of Gmail, JMAP or Graph waits
for the search without `while_awaited`, all tests still pass. An unused search then holds the reader of the account. The
code is correct now.

For JMAP, add a test to `jmap/sync_tests.rs` with the setup of `body_fetches_reuse_one_session`. Send `body_actor` a
`Search` with a closed receiver, then one with an open receiver. Make sure that the server gets `Email/query` only for
the second one. For Graph, use `body_actor` as `a_search_waits_when_the_server_asks_and_reports_a_refusal` does. For
Gmail, a test needs the addresses of the server as a parameter of the reader, because `answer_reader_command` uses fixed
ones.

This is from a read of the code only.
