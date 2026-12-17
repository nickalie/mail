---
worth: maybe
where: src/undo/permission.rs:54
added: 2026-12-17
---
# The permission notice does not record for which account a browser consent runs

`Undo::consenting` is a flag with no account. `ask_again` uses `asking.first()`. With two waiting accounts, a close
during a consent can show "allow in the browser" for an account that has no page open. The Cancel button of that
notice then does nothing, and Close declines the wrong account. With one account, a close before the browser opens
loses the cancel, and the notice comes back for the declined account. No mail is lost: the drafts stay.

Make `consenting` a `Cell<Option<i64>>`. In `ask_again`, use `show_consenting` only for that account. In `decline`,
cancel only when the account agrees. In the `open_url` callback, show the consent notice only while the account is
still in `asking`. In the "Closed meanwhile" branch of `allowed`, hide a Permission notice of that account.
