-- A push took the approvals back and left the reviewers' marks on "approved": the two go together
-- now, and the marks left before say what they did.
UPDATE merge_request_reviewers r SET state = 'reviewed'
 WHERE r.state = 'approved'
   AND NOT EXISTS (SELECT 1 FROM approvals a WHERE a.merge_request_id = r.merge_request_id AND a.user_id = r.user_id);
