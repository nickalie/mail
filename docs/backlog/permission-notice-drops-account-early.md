---
worth: yes
where: src/undo.rs:497
added: 2026-12-17
---
# When one waiting send ends, the permission notice stops asking for the whole account

`Undo::finished` calls `stop_asking(account_id)` when any watched send that waits for the permission ends. It does
not look for other entries of `self.pending` that wait for the same account. Thus a cancelled or failed send (for
example a changed From, or a connection failure at the hourly retry) removes the Allow button while other sends still
wait. They wait until their own retry, up to one hour, with no prompt. The doc of `stop_asking` says that nothing
waits any more.

In `finished`, call `stop_asking` only when no remaining entry of `self.pending` has `needs_permission ==
Some(account_id)`. Do not limit this to success.
