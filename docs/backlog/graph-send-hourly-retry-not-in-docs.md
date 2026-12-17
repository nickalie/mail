---
worth: yes
where: docs/features.md:500
added: 2026-12-17
---
# The docs do not tell that a scheduled message that waits for the permission is tried each hour

After the user closes the permission notice, a scheduled send stays `pending` with `not_before` one hour later
(`PERMISSION_RETRY_MS`). Then it goes out by itself when SMTP works or the permission was given on another device, or
the notice comes back. `docs/features.md` tells neither. Add one sentence after "shows the reason", and keep the
**Send now** sentence.
