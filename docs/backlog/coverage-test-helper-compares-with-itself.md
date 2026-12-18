---
worth: yes
where: src/agents/bridge/tests/sync_coverage.rs:1135
added: 2026-12-18
---
# The checks around `folder_when_up_to_date` can never fail

The comment of `folder_when_up_to_date` says that the helper gives the subjects and the coverage. The helper returns
only the subjects, and only when they are equal to `expected`. In all other cases it panics. Thus the four `assert_eq!`
calls around it compare `expected` with itself. The panic is the real check, so the tests hide no fault.

Return nothing from the helper, call it without `assert_eq!`, and change the comment.
