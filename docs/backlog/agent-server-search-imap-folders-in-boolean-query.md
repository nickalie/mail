---
worth: yes
where: crates/flectar-mail-core/src/db/repo/search.rs:1013
added: 2026-12-26
---
# A folder in a query with "OR" or "-" does not limit a server search of an agent on IMAP

`found_page` examines only `q.filters`. If a query has a negation, an `OR` or parentheses, `parse` puts all its parts
in `q.expression`, and `q.filters` is empty. For IMAP, `search/server.rs` makes such a folder part wider, and
`imap_folders` reads only the folder parts at the top level.

A possible failure: `invoice -in:sent` on an IMAP account also gives messages from Sent. `(in:inbox OR in:sent) invoice`
also gives messages from Archive. `search_messages` gives the correct mail for the same query. The agent gets no
hidden mail, because the scope of the folders still applies.

To correct it, let `found_page` also examine the folder, flag, date and size parts of `q.expression`. Text and
attachment parts must count as a match there, because only the server can examine them.

This is from a read of the code only. No test confirms it.
