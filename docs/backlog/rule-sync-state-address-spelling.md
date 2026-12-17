---
worth: yes
where: crates/flectar-mail-core/src/rule_sync/state.rs:131
added: 2026-12-17
---
# The rule sync state is lost when Google gives the Gmail address in a different spelling

`state::read` compares the address of the state with the address of the account through `same_address`. That
function only trims and ignores ASCII case. A later sign-in can write a different spelling of the same Gmail mailbox
into `accounts.email` (for example `john.doe@gmail.com` instead of `johndoe@gmail.com`, or `googlemail.com`).
`read` then gives `None` for the same account. The links, the `local` parts, the `pending` write and the deletes that
are not sent are lost, and the next sync starts with a first merge again.

Remove `same_address` and use `crate::accounts::same_mailbox(&state.email, email)` in `read`. Add a test with a Gmail
address that has dots.
