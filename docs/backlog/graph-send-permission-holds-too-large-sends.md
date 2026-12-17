---
worth: maybe
where: crates/flectar-mail-core/src/queue/mod.rs:207
added: 2026-12-17
---
# A send over 4 MB waits for a Graph permission that cannot help it

On `NeedsSendPermission`, `graph_sends::wait` flags each due send of the account, with no size check. The comment
says "Every send of the account needs it", but `through_graph` returns `TooLarge` for a message over 4 MB before it
asks for a token. A large send that is flagged with a small one shows the wrong reason: on Close it fails with "needs
your permission", and on Allow it fails later as too large. It is held for up to one hour.

Skip the sends that cannot fit in `wait`, or change the comment and let the large send keep its own reason.
