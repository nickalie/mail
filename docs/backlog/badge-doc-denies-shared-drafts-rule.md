---
worth: yes
where: crates/flectar-mail-core/src/db/repo/counts.rs:2
added: 2026-12-04
---
# The module comment of the badges denies the shared Drafts rule

The module comment of `counts.rs` says that it is "Kept out of threads.rs so the two evolve independently". But
`drafts_sql` uses `threads::in_drafts`, so a change of the Drafts rule changes the list and the badge together. The
fault has no effect at runtime.

Say in the comment that the Drafts list and its badge share `threads::in_drafts`.
