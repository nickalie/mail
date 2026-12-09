---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail.rs (PreparedDraft::plaintext, finalize_sent_draft)
added: 2026-12-09
---
# Two comments on the sent copy of a Gmail draft say more than the code does

The doc of `PreparedDraft::plaintext` and the comment in `finalize_sent_draft` say that the sent copy keeps the MIME
that the send built. The code keeps that MIME only when it has files. A signed or encrypted send without files keeps
the cached body and the `raw_path` of the draft. The code is correct.

Make the two comments narrower: a protected send with files keeps the MIME that the send built; a send without files
keeps the body of the draft.
