-- Assistants no longer introduce themselves as AI unless the shop switches that on.
ALTER TABLE notebooks ALTER COLUMN disclose_ai SET DEFAULT false;
UPDATE notebooks SET disclose_ai = false;
