---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:623
added: 2026-12-17
---
# A pending rename of a legacy `Flectar Mail: X` rule counts as an edit here

The link of a legacy prefixed Outlook rule keeps the digest of the prefixed rule until the rename PATCH is done, so
`local_changed` is true although the user changed nothing. The rename can stay pending for many passes (the write
limit, a 429, a network error, a refused name). Meanwhile:

- If the rule's folder goes out of the context, `fate` gives `Fate::Goes` through `render().is_err()`, and the pass
  deletes the Outlook rule and logs `Removed`. A normal link keeps its item in this case.
- If Outlook changes the rule, `fate` gives `Fate::Server`. The pass logs `ServerNewer` instead of `Changed`, keeps
  the prefixed name here, and does not remove the prefix later.

Possible fix: keep the pending rename in the link (a target name, as `moving` does for the order), and leave it out
of `local_changed`. When the server version wins while the rename is pending, remove the prefix again and log
`Changed`.
