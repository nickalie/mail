---
worth: maybe
where: src/agents/server/save_attachment.rs (holds_settings)
added: 2026-12-05
---
# Windows: a volume mounted in a folder looks hidden to `save_attachment`

On Windows, `holds_settings` reads the hidden attribute of each folder above the file with `metadata()`. It skips
only the root of a drive letter. When a volume is mounted in a visible NTFS folder (for example `C:\Data`), the
call can follow the mount point and read the root of the volume, which Windows marks as hidden. Then an agent
cannot save a file anywhere on that volume. Also, a hidden mark on the mount folder itself is not seen.

Possible fix: use `symlink_metadata()` on each folder of the resolved path, or skip each folder that is the root
of a volume. Test it on Windows with a volume that has no drive letter before the change.
