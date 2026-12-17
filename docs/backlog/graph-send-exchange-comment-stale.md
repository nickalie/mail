---
worth: yes
where: crates/flectar-mail-core/src/queue/mod.rs:1650
added: 2026-12-17
---
# Comment in send_action says the accounts that are not Exchange always use SMTP

The comment above `let exchange = …` in `send_action` says "the others hand it to an SMTP server". The branch under
it calls `graph_send::submit`, which can send the mail of an IMAP or POP3 Microsoft account through Graph. Say that
the others use SMTP, or Graph for Microsoft accounts whose SMTP sign-in Microsoft refuses.
