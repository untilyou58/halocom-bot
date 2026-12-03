-- Follow-up messages when a customer goes quiet after the assistant's reply.
ALTER TABLE notebooks
    ADD COLUMN followup_minutes integer NOT NULL DEFAULT 30,
    ADD COLUMN followup_max     integer NOT NULL DEFAULT 2;

ALTER TABLE conversations
    -- Follow-ups sent since the customer's last message.
    ADD COLUMN followups_sent integer NOT NULL DEFAULT 0,
    ADD COLUMN customer_name  text;
