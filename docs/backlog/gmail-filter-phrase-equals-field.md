---
worth: maybe
where: crates/flectar-mail-core/src/rule_sync/gmail.rs:660
added: 2026-12-17
---
# Gmail `canonical` makes a quoted From or To phrase of several words equal to the structured field

`gmail::canonical` makes the query `from:"john smith"` equal to the field `from: "john smith"`. The next push of the
rule thus writes the field form. The Gmail web UI shows a From field of several words as `from:(john smith)`, which
matches both words in any order. If the API field has that meaning, the filter matches more mail after a push that
did not change it. The same rule also has two forms: alone, and next to a Cc or Body term.

This is not confirmed: the Gmail API documents do not say if the `from` field is a phrase or a set of words. Only
From and To values of several words are affected. The lead accepted `from:"a"` equal to `from: "a"` for one word.

Possible fix: write a structured field for From and To only when the value has no whitespace. A value of several
words then stays in the quoted `query`, and `canonical` keeps the two forms apart.
