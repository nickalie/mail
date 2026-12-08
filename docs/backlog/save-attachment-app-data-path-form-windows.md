---
worth: yes
where: src/agents/server/save_attachment.rs (new_file, the keeps_file call), crates/flectar-mail-core/src/agents.rs (Core::keeps_file)
added: 2026-12-08
---
# On Windows, the refusal of the data folder of the app can never match

`new_file` calls `core.keeps_file(opened.path())`. On Windows, `Folder::path()` comes from
`GetFinalPathNameByHandleW` without the `\\?\` prefix (`usual_form`). `keeps_file` canonicalizes `data_dir` and
`cache_dir`, which gives the `\\?\C:\...` form, and compares with `Path::starts_with`. `Prefix::Disk` is not equal
to `Prefix::VerbatimDisk`, so `keeps_file` is always false on Windows.

In a default install, the `AppData` name check of `holds_settings` refuses the folder first. If the user moves
AppData to a folder without that name and without the hidden attribute, an agent can make new files in the data
folder of Flectar Mail. CI runs the bridge test only on Linux, so no test finds this.

Give the same form of path to both sides: for example give the canonicalized `resolved` path to `keeps_file`, or
make `keeps_file` remove the verbatim prefix as `folder_key` does. Add a Windows test.
