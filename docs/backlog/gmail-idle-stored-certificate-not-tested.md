---
worth: yes
where: crates/flectar-mail-core/src/sync/gmail/idle_tests.rs:217
added: 2026-12-08
---
# No test makes sure that Gmail IDLE ignores the certificate that the account stores

`open()` in `sync/gmail/idle.rs` takes the trusted certificate only from its `Endpoint`. For `imap.gmail.com`, this
is empty, thus only the system trust store checks the server. The code is correct now, but no test holds this rule.
The unit fixture stores no certificate on the account, the account of `tests/gmail_idle.rs` has no
`trustedCertificatePem`, and `only_gmail_s_own_server_receives_the_token` only compares the `GMAIL` constant. If a
later change uses the stored certificate again, a second root certificate can vouch for `imap.gmail.com` and can
receive the Google token, and all tests still pass.

Add a unit test in `idle_tests` that stores `CERT` (or a different self-signed PEM) in
`config.settings.connection.trusted_certificate_pem` and uses an `Endpoint` with an empty `trusted_certificate_pem`.
Make sure that the test server never receives `AUTHENTICATE` and that IDLE does not start.
