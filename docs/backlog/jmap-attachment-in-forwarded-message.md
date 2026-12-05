---
worth: yes
where: crates/flectar-mail-core/src/db/repo/messages.rs (replace_attachments)
added: 2026-12-05
---
# A file in a forwarded message can get the JMAP blob of an outer file

A JMAP server lists no file inside a forwarded message. When the full message arrives, such a file can match the row of
an outer file with the same name and type. It then gives the bytes of the outer file. Do not give a row with a JMAP
blob to a part id that contains a dot.
