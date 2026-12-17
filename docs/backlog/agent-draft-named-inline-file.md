---
worth: yes
where: src/agents/server.rs (listed_attachments), crates/flectar-mail-core/src/draft_files.rs (show_draft_files), crates/flectar-mail-core/src/agents.rs (show_staged_attachments)
added: 2026-12-16
---
# Agents do not see a named inline file of a synced draft

For drafts, `listed_attachments` selects the files with `!is_inline`. Since the merge of upstream #689,
`part_is_inline` also gives `is_inline = 1` to a part with `Content-Disposition: inline`, a file name and no
Content-ID. Some mail apps write drafts with such parts. The reader shows the file, and `get_draft` makes it a file of
the draft. But an agent that reads the draft does not get it in the list of attachments.

Fix: select the synced files of drafts with `mime::is_file_part`. `AttachmentMeta::in_body` has the opposite of this
value for a message from the database. Use the same rule in all three places:

- `listed_attachments` selects the files that an agent sees.
- `Core::show_draft_files` keeps only the synced parts with `is_inline` when the draft has staged files. If this rule
  does not change, a synced copy of the file stays in the list next to its staged copy.
- `show_staged_attachments` selects no files. It uses `!is_inline` to find the synced files without a name, and it
  gives them a name. If this rule does not change, an inline file without a name comes into the list with no name.

Add a test with a draft that has such a part.
