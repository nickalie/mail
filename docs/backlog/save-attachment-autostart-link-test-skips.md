---
worth: yes
where: src/agents/bridge.rs (links_to_folders_that_start_programs_get_no_file), .github/workflows/quality.yml
added: 2026-12-08
---
# The link test of save_attachment can skip the autostart case on CI and nobody sees it

`links_to_folders_that_start_programs_get_no_file` examines a link to `/etc/xdg/autostart` only when that folder
is on the computer. When the folder is missing, the test writes a line to stderr and examines only the PATH case.
`cargo test` captures that line, so the test passes and nobody sees the skip.

The ubuntu-24.04 runner of the Linux job probably has the folder, but nobody checked this. If the image changes,
the autostart case can stop on CI and no job fails.

Make the skip fail on CI. For example, add a step `sudo mkdir -p /etc/xdg/autostart` before "Run the default
test suite" in `.github/workflows/quality.yml`, and in the test, assert that the folder is there when `CI` is set.
