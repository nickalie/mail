---
worth: maybe
where: crates/flectar-mail-core/src/sync/exchange.rs (`body_actor`, `place_tree`)
added: 2026-12-28
---
# A Graph search that stops during the folder refresh can leave unused body files

When a result is in a folder that this device does not know, `find` in `exchange/search.rs` reads the folders of the
account again. `place_tree` writes the folder tree and its delta state to the database. Then `publish` deletes the body
files of removed messages and sends `MailUpdated`. `while_awaited` can stop the search between these two steps. The
write still commits, because the thread of the database runs it. The next sync pass gets no more changes for these
folders, thus nothing does the second step again.

A possible failure: the server deleted a folder with mail that is kept here, and no sync pass ran after that. A search
finds a result in a new folder, and its caller stops the wait in the short time between the two steps. The body files of
the removed messages stay on the disk. An open mail list shows the removed conversations until its next refresh. No mail
on the server is lost, and an agent gets no hidden mail.

`AccountHandle::abort` can stop a sync pass at the same place. To correct both, let a later step find the files that no
message uses. Do not move the two steps to a task of their own: after `AccountHandle::stop`, no worker can write.

This is from a read of the code only. No test confirms it.
