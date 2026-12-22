---
worth: yes
where: crates/flectar-mail-core/src/lib.rs (spawn_actor_unless_running)
added: 2026-12-22
---
# The start of the app starts a mail worker without the swap lock

Each start of a mail worker must hold `worker_swap_lock`: `spawn_actor` and `spawn_local_actor` do. But
`spawn_actor_unless_running`, which the start of the app calls for each account, takes only the lock of `handles`.

`spawn_actor` removes the old worker, waits for its end, and then adds the new one. If the user signs in again or
changes an account while the app starts, `spawn_actor_unless_running` can add a worker in that gap. `spawn_actor` then
stops that worker and puts its own in its place. Thus two workers can sync one account for a short time. No body stays
claimed, because `request_body` claims it under `worker_swap_lock`.

Fix: take `worker_swap_lock` in the first line of `spawn_actor_unless_running`, as `spawn_local_actor` does.
