---
worth: yes
where: crates/flectar-mail-core/src/graph_send.rs:91
added: 2026-12-17
---
# A Graph refusal hides every SMTP error on an account that prefers Graph

In `graph_send::submit`, the arm `Err(_) if turned_down.is_some() => true` returns the outcome of Graph for each SMTP
error except `SendUncertain`, not only for the 5.7.139 sign-in refusal. Thus a connection failure or a 4xx after a
local `TooLarge` becomes a permanent `ExchangeRefused` and skips the offline deferral. A 550 for a recipient shows the
text about Authenticated SMTP. A `NeedsSendPermission` holds all due sends of the account, although SMTP works.

Let the outcome of Graph win only when `smtp::refuses_sign_ins(error)` is true. Otherwise return
`Submission::Smtp(smtp)`. Add a test with a preferred account, a Graph refusal and an SMTP failure that is not about
the sign-in.
