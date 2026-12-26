---
worth: yes
where: ui/components/email-composer.slint:404 (asks)
added: 2026-12-26
---
# On macOS, the composer commands in the menu stay active while a file question shows

The composer asks "Open this file?" before it opens a program (`open-confirmation`). The property `asks` controls
`MenuCommands.composer-asks`, but it does not include this question. In the menu bar, Send, Attach and the format
commands thus stay active while the question shows. A click on Send sends the message. The usual checks before a send
still run.

Add `|| root.open-confirmation` to `asks`, and add the case to the tests.
