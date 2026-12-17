---
worth: yes
where: crates/flectar-mail-core/src/new_file.rs (tests, Windows platform::open)
added: 2026-12-08
---
# No Windows test makes sure that `Folder::open` refuses a link or a junction

The Windows `platform::open` opens the folder with `FILE_FLAG_OPEN_REPARSE_POINT` and accepts it only when
`handle.metadata()?.is_dir()` is true. std makes `is_dir` false for a reparse point with a name-surrogate tag
(symlinks and junctions). Thus a link or a junction in the place of the folder does not open.

No test makes sure of this on Windows. `a_link_in_the_place_of_the_folder_does_not_open` is `#[cfg(unix)]`. If a
later edit examines only `FILE_ATTRIBUTE_DIRECTORY`, or reads the metadata by path (this follows the link),
`Folder::open` accepts a junction to a different folder, and the file goes into the target of the junction. No
test fails. CI runs tests only on Linux, so a Windows test helps only with a Windows run.

Add a `#[cfg(windows)]` counterpart: make a folder and a link to it (a junction, or
`std::os::windows::fs::symlink_dir`; skip the test when the privilege is missing). Assert that
`Folder::open(link)` fails and `Folder::open(folder)` succeeds. Write it only with a Windows machine to run it.
