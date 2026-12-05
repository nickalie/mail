-- A text attachment keeps the bytes of its sender. This is the charset that
-- its part declared, so that the app can read the text.
ALTER TABLE attachments ADD COLUMN charset TEXT;
-- Before, the cache held text attachments in UTF-8, under a declaration of
-- their old charset. The app takes each again from its source when it is
-- next opened: the message kept on this device, or its IMAP section. A JMAP
-- blob always had the bytes of the sender. Drafts and sent mail keep the
-- files that were written here.
UPDATE attachments SET file_path = NULL
WHERE file_path IS NOT NULL
  AND mime_type LIKE 'text/%'
  AND jmap_blob_id IS NULL
  AND EXISTS (
    SELECT 1 FROM messages m
    WHERE m.id = attachments.message_id
      AND m.is_draft = 0
      AND m.is_outgoing = 0
      AND (m.raw_path IS NOT NULL OR attachments.imap_section IS NOT NULL)
  );
