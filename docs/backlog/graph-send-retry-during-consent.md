---
worth: no
where: crates/flectar-mail-core/src/graph_send.rs:224
added: 2026-12-17
---
# A retry that runs during the browser consent parks the send again after Allow

`graph_sends::release` changes only rows in state `pending`. If the hourly retry claims a waiting send while the user
is in the browser, it can get `NeedsReauth` before the grant is stored, and `wait` flags it again after `release`.
The notice then asks again, and a second Allow (with no browser) releases the send. Nothing is lost or sent twice.

Possible fix: in the `NeedsSendPermission` branch, look at the token once more before `wait`.
