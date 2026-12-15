---
worth: yes
where: src/agents/server.rs (listed_attachments), crates/flectar-mail-core/src/agents.rs (show_staged_attachments)
added: 2026-12-16
---
# Agents do not see a named inline file of a synced draft

For drafts, `listed_attachments` and `show_staged_attachments` select the files with `!is_inline`. Since the merge of
upstream #689, `part_is_inline` also gives `is_inline = 1` to a part with `Content-Disposition: inline`, a file name
and no Content-ID. Some mail apps write drafts with such parts. The reader shows the file, and `get_draft` makes it a
file of the draft. But an agent that reads the draft does not get it in the list of attachments.

Fix: select the synced files of drafts with `mime::is_file_part`. `AttachmentMeta::in_body` has this value for a
message from the database. Use the same rule for `retain` in `Core::show_draft_files` (`draft_files.rs`). If not,
a synced copy of the file stays in the list next to its staged copy. Add a test with a draft that has such a part.
