---
worth: yes
where: crates/flectar-mail-core/src/db/repo/messages.rs (`DECIDES_FOR_AGENTS`)
added: 2026-12-27
---
# On IMAP, the mail on this device can show agents a copy of a message in a hidden folder

On IMAP, a message in more than one folder is a copy in each. The database has one folder for it: the first folder where
the sync or a search on the server found it. Nothing there shows that a different folder also has the message. This is
usual on Gmail over IMAP, where each label, the Inbox, Sent and All Mail have a copy.

A possible failure: a message is in "Private" and in "Work", and it is stored in "Work". "Private" is hidden from agents,
and "Work" is not. Then `search_messages`, `list_messages` and `read_message` give the message to an agent. The user guide
says that a message stays out when any of its folders is hidden from agents. The sync did this before the server search
of agents came.

`search_mail_server` does not give such a copy: `leave_out_copies` in `sync/engine.rs` looks for the Message-IDs in the
hidden folders on the server. It does not remove a copy that is already on this device, and it cannot find one of these:

- A message without a Message-ID, or with characters outside ASCII in it. It stays out while the user hides a folder. If
  only Spam and Trash are hidden, the agent gets it.
- A copy that goes to a hidden folder while results wait for the next page.
- A copy whose Message-ID has no angle brackets in the header. `Filter::MessageId` always asks for the ID with brackets, and
  a server finds only the exact text. The agent gets the message, also while the user hides a folder. To correct it, ask
  for the ID in both forms in `leave_out_copies`.

The field `unread_only_on_server` of `list_messages` has the same limit: `server_only_unread` in `agents/sync.rs` of the core
crate counts a message in "Work" on the server that also has a copy in "Private". For Gmail and JMAP accounts, the field
is null while the user hides a folder. For Gmail over IMAP, it is not.

The one folder in the database can also hide a message that an agent can read. An earlier search stored a sent message as
its copy in All Mail, and then the user hides All Mail from agents. `search_mail_server` finds the message in Sent, but
`store_headers` keeps it in All Mail. The answer leaves it out and does not tell this. The query `in:sent` loses the same
message when no folder is hidden, also in the app window. Do not move the message to Sent in a search of an agent, because
the user then sees it in a different folder.

To correct these, keep the other folders of an IMAP message, as `message_folders` does for Gmail and JMAP. As
an alternative, tell the limit in `docs/features.md`.

This is from a read of the code only. No test confirms it.
