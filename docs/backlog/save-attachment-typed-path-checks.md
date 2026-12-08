---
worth: yes
where: src/agents/server/save_attachment.rs (new_file, holds_settings), src/agents/bridge.rs (agents_save_attachments_only_as_new_files_in_visible_folders)
added: 2026-12-08
---
# `save_attachment` gives the typed path to a check that expects a resolved path

`new_file` now also calls `holds_settings(given)` with the path as the agent typed it. `holds_settings` was made
for a file in a resolved folder, and its doc still says so. Two results:

- No test fails if `|| holds_settings(given)` is removed. Each hidden case of the bridge test is also hidden
  after it is resolved. Add a hidden link to a visible folder to the unix block of the test, for example
  `symlink(at("2026"), at(".shortcut"))` with `(at(".shortcut").join("invoice.pdf"), "Hidden files")`, and make
  sure that `2026` stays empty.
- On Windows, `holds_settings` reads the attributes of each folder above the file, and a folder that it cannot
  read counts as hidden. A typed path such as `C:\Users\alex\Old\..\Bills\invoice.pdf`, where `Old` does not
  exist, resolves, but `Old` fails to read. Thus the save is refused as "Hidden files and folders…". Before
  #604, the save succeeded. The failure is safe and rare.

A good design: split `holds_settings` into a check of the names (for the typed and the resolved path) and the
check of the Windows attributes (only for the resolved path). Update the doc comment. See also
[windows-mounted-volume-hidden-root.md](windows-mounted-volume-hidden-root.md).
