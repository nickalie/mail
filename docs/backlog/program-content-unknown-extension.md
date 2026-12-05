---
worth: no
where: src/attachment_open.rs (program_type)
added: 2026-12-05
---
# A program with an unknown extension opens with no question

The app asks before it opens an attachment if the extension is in `PROGRAM_EXTENSIONS`, or if the name has no
extension. It does not read the content. On Linux, `xdg-open` and `gio` can select the app by the content if they do
not know the extension. Thus a Windows installer with the name `Invoice.2027` opens with no question.

This is not a real risk now. The other app gets a read-only copy without the execute bit, so the system does not run
it. Only a system with a loader, for example Wine, as the default app for this content can run it. A check of the
content must copy the rules of shared-mime-info, and each review found more rules that were missing.

Scripts of some interpreters also have an unknown extension: `ahk`, `au3`, `rbw`, `tcl` and `tk`. They run only if the
user installed the interpreter. Add them to `PROGRAM_EXTENSIONS` with the next change of the list.
