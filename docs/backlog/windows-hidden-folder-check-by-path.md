---
worth: maybe
where: src/agents/server/save_attachment.rs (in_hidden_folder), src/agents/server/attachments.rs (open)
added: 2026-12-08
---
# Windows: the check of hidden folders reads each folder by its path again

When an agent attaches a file, `open` gets the path of the open file from its handle. The name rules then examine
that path, thus a folder that changes to a link during the call cannot open a closed file. But on Windows,
`in_hidden_folder` reads the hidden attribute of each folder above the file with `metadata()`, by path, and
`metadata()` follows junctions. A second process can rename a hidden folder and put a junction to a visible folder
in its place after `path_of` and before the check. Then the check passes and the app attaches the file from the
hidden folder. The time window is small, and the process must already be able to rename folders of the user. The
name rules (dot names, `AppData`, `ProgramData`) are not affected.

Possible fix: open each folder above the file with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`,
read its attributes from that handle, and refuse a folder that is a reparse point. First find out which reparse
points OneDrive and other file services put in the folders of the user, because the fix must not refuse them. See
also `windows-mounted-volume-hidden-root.md`, which touches the same loop.
