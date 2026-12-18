---
worth: no
where: crates/flectar-mail-core/src/mail_security.rs
added: 2026-12-18
---
# The key check of old Gmail copies cannot see a deleted subkey

`lists_decryption_keys` examines the encryption subkeys that GnuPG lists. If the user deleted the subkey of a message
from the keyring, and an older subkey that did not expire is still there, the list shows no difference. The same is
true for a primary key that can encrypt. Then the cleanup removes the copy, and the copy of Gmail does not open.

This needs two encryption subkeys in force at the send, and the delete of the newer one before the first cleanup.
GnuPG hides the key in the message (`--throw-keyids`), so only a decryption can find this case. The design permits no
decryption, as it can ask for a passphrase.
