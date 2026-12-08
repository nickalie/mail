---
worth: yes
where: crates/flectar-mail-core/src/new_file.rs (module doc, Folder::save_new), src/agents/tools.rs (save_attachment description), docs/features.md
added: 2026-12-08
---
# `save_attachment` docs give the Unix guarantees for all systems

These texts state what only the Unix backend of `new_file` does:

- The module doc of `new_file` says that each step after the checks works from the open folder. On Windows,
  `entry`, `save_new` and the cleanup use `folder.path.join(...)`. See
  [save-attachment-windows-by-path.md](save-attachment-windows-by-path.md).
- The doc of `Folder::save_new` says that only the user can read and write the new file, and that it never has
  permission to run. On Windows, the file gets the inherited ACL of the folder.
- The tool description ("The new file can't run as a program.") and `docs/features.md` say the same. Windows
  uses the extension to decide what runs, and no code examines the extension. Thus an attachment such as
  `setup.exe` or `invoice.pdf.bat` saves as a file that runs on a double-click. Only the Mark of the Web gives a
  warning.

Limit each claim to Linux and macOS (for example "On Linux and macOS the new file has no permission to run"), or
remove it and keep "treat it as data". Change the matching words in the description test in
`src/agents/bridge.rs` too. If the claim must stay true on Windows, that is a new refusal of executable
extensions, and it needs a decision of the maintainer.
