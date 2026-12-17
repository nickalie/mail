---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/merge.rs:348
added: 2026-12-17
---
# A lost answer to an Outlook PATCH gives a wrong "Outlook changed rule" entry

A create keeps `pending` for an answer that gets lost, but an update keeps nothing. If Graph applies a `PATCH` and
the answer is lost, the link keeps the old form and digest. The next pass sees a change on both sides, and an edit
older than `last_ok_at`, so the fate is `Server`. The pass saves the server version (which is the user's own edit)
and logs `ServerNewer`, which is not true.

Possible fix: when both sides changed and `canonical(render(rule)) == canonical[server]`, refresh the link (form,
digest, local), and do not save the rule or log an event.
