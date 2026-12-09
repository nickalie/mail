---
worth: later
where: crates/flectar-mail-core/src/mime/mod.rs (MIME_PLAN_VERSION, part_is_inline)
added: 2026-12-08
---
# The `is_inline` rule changed, but `MIME_PLAN_VERSION` did not

`part_is_inline` now gives false for an `inline` part with a file name and no Content-ID. `MIME_PLAN_VERSION` stays
at 4, but its doc comment records an earlier increase for a change of the `is_inline` rule. The IMAP open path and the
background path use a stored plan again when its version agrees, and they write the rows and the flag from it. Thus an
IMAP message with an old plan and no cached body keeps `is_inline = 1` and flag 0 when the user opens it, until the
repair at the next store open.

Increase `MIME_PLAN_VERSION` to 5 and extend its doc comment.
