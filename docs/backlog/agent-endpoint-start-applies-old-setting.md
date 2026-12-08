---
worth: maybe
where: src/agents/mod.rs (core_ready, set_enabled)
added: 2026-12-08
---
# The start of the agent endpoint can apply a value of agent access that is older than a change in Settings

At start, `core_ready` reads the settings in a task and then calls `set_enabled` with the saved value of agent access.
Settings saves a change and then calls `set_enabled` too. Nothing puts the two calls in order. If the user turns
access off in the milliseconds between the read of the task and its `set_enabled`, the task can open the endpoint
with the old value. The endpoint then stays open while Settings shows off, until the next change or until the app
stops. Each call still reads the access settings again and refuses with "access is off", thus an agent gets no data.

`main` has the same order. A review of the attach guards found it. Two fixes of that review added a gate in
`Lifecycle`, and each one made a new order problem. The gate is removed, because the copies of attached files no
longer need it.

Possible fix: make `set_enabled` read the saved setting itself in the runtime, and serialize all calls through one
task or channel, thus the last saved value always comes last. Add a unit test for the order.
