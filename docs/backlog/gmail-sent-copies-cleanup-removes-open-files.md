---
worth: maybe
where: crates/flectar-mail-core/src/gmail_sent_copies.rs
added: 2026-12-18
---
# The cleanup of old Gmail copies can remove cached files that are in use

The cleanup of old plaintext copies (`gmail_sent_copies.rs`) removes cached attachment files and attachment rows.
It does not examine if something uses these files at that time:

- An open composer (Forward or Edit as New) keeps the cache path of each file of the original message in
  `ComposeFile.path` (`src/composer.rs`, `attach_original_files`). If the cleanup removes the file, the next save
  of the draft fails with "No such file or directory". The user must attach the file again. Gmail still has the
  message, so no data is lost.
- `remove_unused_sent_copies` takes a snapshot of the cached files from the database, and then lists the folder.
  A cache writer writes the file before it sets `file_path`. A file that it writes between these two steps can
  look loose and go, if its bytes are the same as a file of an unused copy. `still_cached` fetches it again later,
  but an open in progress can get a missing file.

Both windows are short, and they occur only while old copies stay. Possible fixes: postpone a message whose files
a composer uses, and keep loose files that changed after the run started.
