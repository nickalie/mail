---
worth: maybe
where: crates/flectar-mail-core/src/new_file.rs (Windows platform::entry, platform::save_new)
added: 2026-12-08
---
# On Windows, `new_file` still uses the folder path after the checks

`Folder` holds the folder handle open without `FILE_SHARE_DELETE`, so no program can move or delete the folder.
But `entry`, `save_new` and the cleanup use `folder.path.join(...)`, not the handle. The goal of #604 is that
each step after the checks works from the open folder, "as far as windows-sys allows".

windows-sys 0.61 has the calls for this:

- `NtCreateFile` with `OBJECT_ATTRIBUTES.RootDirectory` set to the folder handle (feature
  `Wdk_Storage_FileSystem`) for the temporary file.
- `SetFileInformationByHandle(FileRenameInfo)` with `RootDirectory` set to the folder handle and
  `ReplaceIfExists = FALSE` for the new name.

The risk now is small: the open handle stops a move of the folder, and NTFS possibly refuses to rename a parent
folder that has an open child (not examined on Windows). Do this only with a Windows machine to test it. Else
write the limit in the module doc (see [save-attachment-windows-claims.md](save-attachment-windows-claims.md)).
