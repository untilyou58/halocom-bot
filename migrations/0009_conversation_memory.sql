-- What the assistant has learned about this customer so far; kept up to date as
-- the conversation grows past the recent messages sent to the model.
ALTER TABLE conversations ADD COLUMN memory text NOT NULL DEFAULT '';
