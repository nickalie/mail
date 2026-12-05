---
worth: yes
where: src/attachment_launcher_tests.rs (a_click_on_a_drafts_file_starts_the_default_app)
added: 2026-12-05
---
# The launcher test of a draft can lose a click on a slow machine

The composer ignores a click while the opener is busy. The test waits 800 ms before the second and the third click,
and the opener is busy for at least 500 ms of that time. If the machine stops for longer than the rest, the composer
ignores the click and the test fails.

Wait until `opener.ready()` of the draft is true before these clicks. Keep the fixed wait only for the check that the
program did not start. Also correct the comment above the wait: the opener stays busy after the file is on its way.
