---
worth: yes
where: src/attachment_open.rs (copy)
added: 2026-12-05
---
# On macOS, the copy of an opened attachment has no quarantine mark

On Windows, the copy that the other app gets has the mark of the web. On macOS, it has no `com.apple.quarantine`
attribute. Thus Gatekeeper does not examine a program that comes from an opened archive or disk image. Download also
does not set the attribute.

Set the attribute on the copy and on a downloaded file. Test it on a Mac.
