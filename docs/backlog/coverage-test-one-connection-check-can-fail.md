---
worth: yes
where: src/agents/bridge/tests/sync_coverage.rs:221
added: 2026-12-18
---
# The check for one download connection can fail with one correct worker

`the_start_keeps_the_older_mail_download_of_an_account_added_before_it` expects that only the connection of the held
search looked for older mail. `add_account` starts the worker first, and then sets the mail history to `All`. If the
setting arrives during the first history step, that step can use `All` on one connection. The worker then signs out and
continues on a second connection. The list has two connections, and the test fails. The time window is very narrow.
This is from a read of the code only.

Compare only the last connection of the list with the connection of the held search. The connection of a second worker
comes last, so the test still finds it.

Change the record of the searches in the same work:

- `older_mail_searches` stores a UID range that no code reads. Remove it, and give names to the other fields.
- `wait_if_held` also records the search, but its name and its comment tell only about the wait. Move the record step
  to its own function.
