---
worth: no
where: src/main.rs (remove_copies)
added: 2026-12-05
---
# The cleanup at the start can remove a new copy of an attachment

`remove_copies` runs in the background when the app starts. If the user opens an attachment before it ends, it can
remove the new copy. Then the file does not open, and a second click opens it. The cleanup usually takes some
milliseconds, so this is not a real risk.
