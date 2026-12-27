---
worth: maybe
where: crates/flectar-mail-core/src/sync/engine.rs (`run_body_fetcher`)
added: 2026-12-27
---
# A server search of an agent holds the reader of the account

Each account has one reader, which does one command at a time: `run_body_fetcher` for IMAP, `run_reader` for Gmail and
`body_actor` for JMAP. A search on the server is one of these commands. The reader stops a search only when nobody waits
for it.

A possible failure: an agent searches an IMAP account with many folders, or a server without a text index. One page can
take many seconds there. The user then opens a message that has no cached body, or a file. It loads only after the page
ends, or after the limit of 45 s for the call. An agent can search 10 times a minute. No result is wrong and no data is
lost. Cached messages open at once. A search in the app window has the same effect.

To correct it, give the searches of agents a session of their own. As an alternative, let a `Body` or an `Attachment`
that waits go before the next page of a search. The first way adds a connection for each account, and the server can
limit these. `gmail-draft-upload-blocks-reader.md` tells about the same effect with a different cause.

This is from a read of the code only. No test confirms it.
