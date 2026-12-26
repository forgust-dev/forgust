-- Changes a reviewer asked for hold the merge until they approve, or someone other than the author
-- lifts it: asked again by the author, the review waits (`unreviewed`) and the changes still hold it.
ALTER TABLE merge_request_reviewers ADD COLUMN changes_pending boolean NOT NULL DEFAULT false;
UPDATE merge_request_reviewers SET changes_pending = true WHERE state = 'requested_changes';
