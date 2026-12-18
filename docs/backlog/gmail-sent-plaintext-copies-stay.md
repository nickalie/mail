---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs:4711
added: 2026-12-18
---
# Old plaintext copies of encrypted Gmail messages stay on the disk

From commit 23846abe (2026-12-09) to the merge of upstream at 318e5461, the fork kept a plaintext copy of each signed or
encrypted Gmail message that it sent with files. The copy is `gmail-sent-<draft id>.eml` in the mail folder of the
account, and `messages.raw_path` refers to it. The merge took upstream pull request 987, which writes no such copy. But
no code removes the copies that exist.

The result: the plaintext of these messages and of their files stays on the disk, until the user deletes the message
permanently (`finish_permanent_delete`). In Sent, these messages show their plaintext files, and newer ones show
`encrypted.asc`. Only a user of a fork build from that period can have such copies.

To correct it, add a cleanup in code that runs one time. Do not add a migration: the fork has none of its own. For each
Gmail message whose `raw_path` is such a file in the mail folder of its account:

- Set `raw_path` to NULL, and remove the attachment rows and their cached files, as `take_draft_copies` and
  `finalize_sent_draft` do for a new send.
- Call `fetch_body_again`, so that the body comes from Gmail again.
- After the transaction, delete the file.

Then delete each `gmail-sent-*.eml` file that no message refers to. A test must make sure that the cleanup removes no
other file of the mail folder.

This is from a read of the code only. No test confirms it.
