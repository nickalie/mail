---
worth: yes
where: src/undo/permission.rs:135
added: 2026-12-17
---
# allowed() clears the sign-in state of the app also when it opened no browser

The Allow flow of the permission notice sets `oauth_in_progress` only in the `open_url` callback, but `allowed`
always clears `oauth_in_progress` and `oauth_authorization_url`. If the user starts a different browser sign-in
while the token request runs, and no browser opens for the permission (the scope is already granted, or the request
fails), the other sign-in loses its state. Then the copy-link, retry and paste-redirect handlers do nothing for it.

Do as `src/mail_rules.rs` does: set an `AtomicBool` in `open_url`, and clear the OAuth properties only when it is set.
