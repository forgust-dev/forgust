-- The projects' AI bots review, describe and answer (ADR-0032): "AI
-- assistant", not "AI review". A name someone changed is left alone.

UPDATE users SET name = 'AI assistant' WHERE user_type = 'ai_review_bot' AND name = 'AI review';
