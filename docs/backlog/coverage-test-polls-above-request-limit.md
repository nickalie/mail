---
worth: yes
where: src/agents/bridge/tests/sync_coverage.rs:881
added: 2026-12-18
---
# Two poll loops of the coverage tests go above the request limit of agents

Two loops in `sync_coverage.rs` call `host.call(..).await.unwrap()` up to 300 times, one time each 100 ms. One loop
waits for the end of the check, and the other waits until no account syncs. Agents can make only 120 calls in a minute
(`CALLS_PER_MINUTE` in `src/agents/server.rs`). If the sync needs more than about 12 s, the server refuses a call and
the `unwrap()` panics. The test then does not use its full wait of 30 s, and it does not show its own message.

Poll each 500 ms, 60 times, as `folder_when_up_to_date` does with its 40 times.
