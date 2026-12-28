---
worth: maybe
where: crates/flectar-mail-core/src/agents/sync.rs (`server_only_unread`)
added: 2026-12-28
---
# A JMAP folder that the user may not read stops the count of server mail for agents

A person shares only the subfolder "Team/Plans" on JMAP. The server also lists "Team", without `mayReadItems`. The app
keeps "Team" as a folder that nobody can select. Agents cannot read it, so `unread_only_on_server` of `list_messages` is
null for each folder of that account. The user cannot change this, because the settings do not show "Team".

This matters only after the user shows Spam and Trash to agents. While one of them is hidden, as by default, the field is
null on JMAP for that reason.

The agent gets "unknown". It gets no wrong number and no hidden mail. The fork had the same rule for the Inbox.

Do not only leave out the folders with `selectable = false`. The sync stores "Team" as a folder of a message when the
server names it, and `Scope::shows_message` then keeps the message from agents. The count would include such mail. The user
can also have hidden "Team" before the server took the right away. Decide first if a folder that the user may not read
hides a message from agents. Then use the same rule in the two places.

This is from a read of the code only. No test confirms it.
