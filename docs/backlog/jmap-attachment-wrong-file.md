---
worth: yes
where: crates/flectar-mail-core/src/db/repo/messages.rs (replace_attachments)
added: 2026-12-05
---
# A JMAP attachment can get the bytes of a different file

When the full message arrives, `replace_attachments` compares the part ids of the JMAP server with attachment indexes.
An equal value can be a different file, for example when an image in the text comes first. The row then has the name
of one file and the blob of another. Download and `save_attachment` give the incorrect file.

A file in a forwarded message can also match the row of an outer file with the same name and type.

Fix: do not compare the part id of a row that has a `jmap_blob_id`. Do not give such a row to a part id with a dot.
