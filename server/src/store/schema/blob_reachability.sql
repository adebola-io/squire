-- Blob ownership is determined by the attachment rows, not refcount
-- triggers. Both write paths insert the blob in the same writer transaction.
DROP TRIGGER blobs_ref_timestamp;
DROP TRIGGER result_attachments_ref;
DROP TRIGGER result_attachments_unref;
DROP TRIGGER result_attachments_repoint;
DROP TRIGGER message_attachments_ref;
DROP TRIGGER message_attachments_unref;
DROP TRIGGER message_attachments_repoint;
DROP INDEX blobs_gc;

ALTER TABLE blobs DROP COLUMN unreferenced_at;
ALTER TABLE blobs DROP COLUMN refs;
CREATE INDEX blobs_gc ON blobs(created_at);
CREATE INDEX message_attachments_by_blob ON message_attachments(blob_hash);
CREATE INDEX result_attachments_by_blob ON result_attachments(blob_hash);
