---
worth: maybe
where: crates/flectar-mail-core/src/lib.rs (spawn_actor)
added: 2026-12-18
---
# A new worker can replace a running worker of the same account and not stop it

`spawn_actor` inserts the new handle into `handles` and drops the handle that it replaces. It does not call
`abort()` on the old handle, and `AccountHandle` has no `Drop` impl. Thus the old worker continues until its
channels close, and for some time two workers sync the same account.

`spawn_actor_unless_running` prevents one order of the race at the start (the add first, then the start). The other
order is still possible: the start can start a worker in the gap between the commit of `sync_state='idle'` of an add
and the `spawn_actor` call of that add. The reconnect and restart paths have the same gap. On the reconnect path, the
old worker can complete a cycle with the configuration from before the identity change. The gap is small, because the
start runs one time, after `ui_ready` or after 60 s.

Possible fix: in `spawn_actor`, call `abort()` on the handle that the insert replaces. Add a test that starts two
workers for one account and makes sure that only one continues.
