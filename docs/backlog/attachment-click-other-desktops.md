---
worth: no
where: src/browser.rs (opens_files)
added: 2026-12-05
---
# On a BSD desktop, a click on an attachment gives an error

`opens_files` is true on each desktop, but only Linux, macOS and Windows have a launcher for files. On a different
desktop, a click shows an error. It does not show the preview or download the file. The project has no packages for
these systems.

Let `opens_files` be true only where `open_system_file` has a launcher.
