---
worth: maybe
where: crates/flectar-mail-core/src/server_rules.rs:498
added: 2026-12-18
---
# A push can store the permission again after a fast off and on of the switch

`save_mirror` reads only the off mark of the account, and then writes the mirror of the push with `allowed: true`.
A switch-on runs `stop()` (it sets `allowed = false`) and clears the off mark, but it does not hold the `writer` lock
of the account. If the user turns the switch off and on again while one `remote.remove` or `remote.add` call of a
push is on its way, the next `save_mirror` sees no mark and stores `allowed: true` again. The next first merge then
runs with the old consent, and the user does not see the Allow prompt again.

No server write starts after a stored switch-off, and the user gave consent before. Possible fix: in `save_mirror`,
also keep nothing when the stored `allowed` is false (`repo::server_rules::allowed`). A normal push runs only when
`allowed` is true, so it does not change.
