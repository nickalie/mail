---
worth: yes
where: crates/flectar-mail-core/src/sync/engine.rs (`leave_out_copies`)
added: 2026-12-29
---
# On an IMAP server that does not search by Message-ID, agents can get a copy of a hidden message

`leave_out_copies` looks for the Message-IDs of the results in the folders that are hidden from agents. It uses
`SEARCH HEADER Message-ID`. Some servers give an empty answer to this search, also when the message is there. The comment
of `queue::uid_in_folder` names Stalwart in its default configuration. The function reads the empty answer as "no copy".

A possible failure: a message has a copy in "Work", which agents can read, and a copy in "Private", which is hidden from
agents. An agent calls `search_mail_server`, and the server finds the message in "Work". The search in "Private" gives no
UID. The agent gets the message, and the answer does not tell about the gap.

Upstream corrected its own lookups of a message in `f448715c1`: when the search finds nothing, `queue::uid_in_folder` reads
the Message-IDs of the newest 1,000 messages of the folder. `leave_out_copies` is older than this and does not use it.

To correct it, keep the `SelectedFolder` that `imap::select` returns. For each Message-ID that the search did not find, look
in the Message-IDs of the folder, as `NewestMail` does. Two decisions are necessary:

- A hidden folder can have more than 1,000 messages. Then the newest 1,000 do not prove that there is no copy. Read all
  Message-IDs of the folder, or leave the message out.
- On a server that does search by Message-ID, most results have no copy in a hidden folder. A read of the folder for each
  empty answer makes each search slower. Find first if the server can search by Message-ID, for example with the
  Message-ID of a message that is in the folder.

For a test, the server in `queue/stand_in.rs` has the switch `searches_headers: false`.

`agent-all-mail-copies-on-imap.md` has the other limits of this function.

This is from a read of the code only. No test and no server confirms it.
