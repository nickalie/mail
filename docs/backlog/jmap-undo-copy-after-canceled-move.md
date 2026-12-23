---
worth: yes
where: crates/flectar-mail-core/src/lib.rs:20804
added: 2026-12-23
---
# The undo of a JMAP copy removes mail from a folder that a canceled move put back

The failure on a JMAP account, while the actions wait (for example, the device is offline):

1. The mail is in Inbox and Project. The user archives it.
2. The user copies it back to Inbox.
3. The user takes back the archive. The mail is in Inbox and Project.
4. The user takes back the copy. The mail is in Project only, but Inbox and Project is correct.

The move never went to the server, so its undo only sets it to `cancelled` and adds no new move. The undo of the copy
(the `copy` arm of `revert_action_in`) thus does not see that the mail came back to Inbox for another reason. If the
server has the move, a new move with `takesBack` tells it, and the result is correct.

A canceled move does not show if the user took it back before or after the copy, and the two cases have different
results. Record this order when the move is canceled. Then use it in the `copy` arm. Add the case to
`a_copy_taken_back_leaves_what_an_earlier_move_taken_back_restored` in
`crates/flectar-mail-core/src/jmap/filing_tests.rs`.

This fault is older than the merge of upstream at fa272879. A temporary test confirmed it.
