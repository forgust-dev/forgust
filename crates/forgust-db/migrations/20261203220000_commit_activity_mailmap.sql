-- Commits are now counted with the authors as each repository's .mailmap
-- names them: every project's count starts over, in the background, on its
-- next visit or push (its numbers wait until then, as after a first push).
DELETE FROM commit_activity_state;
