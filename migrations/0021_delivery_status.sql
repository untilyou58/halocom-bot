-- Why a channel last refused to send (e.g. the Zalo OA package does not allow
-- sending through the API). Cleared by the next message that goes through.
ALTER TABLE channels ADD COLUMN send_error text;
ALTER TABLE channels ADD COLUMN send_error_at timestamptz;
-- A reply that was written and kept but never reached the customer.
ALTER TABLE messages ADD COLUMN undelivered boolean NOT NULL DEFAULT false;
