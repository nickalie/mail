---
worth: maybe
where: src/agents/server/save_attachment.rs (in_hidden_folder), used by holds_settings and by src/agents/server/attachments.rs (open)
added: 2026-12-05
---
# Windows: a volume mounted in a folder looks hidden to agents that save or attach files

On Windows, `in_hidden_folder` reads the hidden attribute of each folder above the file with `metadata()`. It skips
only the root of a drive letter. `holds_settings` (for `save_attachment`) and `open` (for files that agents attach
to drafts) call it. When a volume is mounted in a visible NTFS folder (for example `C:\Data`), the call can follow
the mount point and read the root of the volume, which Windows marks as hidden. Then an agent cannot save or attach
a file anywhere on that volume. Also, a hidden mark on the mount folder itself is not seen.

Possible fix: use `symlink_metadata()` on each folder of the resolved path, or skip each folder that is the root
of a volume. Test it on Windows with a volume that has no drive letter before the change, for the save path and
the attach path.
