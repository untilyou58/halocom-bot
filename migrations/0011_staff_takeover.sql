-- When staff own a conversation but have not answered the customer's latest
-- message for this many minutes, the assistant picks it up again (0 = never).
ALTER TABLE notebooks ADD COLUMN resume_minutes integer NOT NULL DEFAULT 15;
-- Last customer message the assistant already tried to pick up, so one message
-- is never retried forever.
ALTER TABLE conversations ADD COLUMN resume_tried_message bigint;
