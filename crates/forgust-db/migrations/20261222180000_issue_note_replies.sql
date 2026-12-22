-- Replies under an issue's comment, as a merge request's: the first comment of a
-- thread has no parent, its replies point at it (deleting it deletes them).
ALTER TABLE issue_notes ADD COLUMN parent_id bigint REFERENCES issue_notes (id) ON DELETE CASCADE;
CREATE INDEX issue_notes_parent_idx ON issue_notes (parent_id) WHERE parent_id IS NOT NULL;
