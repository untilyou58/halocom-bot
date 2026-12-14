-- Auto-replies to comments under a Page's posts. The shop picks which posts get
-- answered; the Page-wide guidance applies to all of them, a post may add its own.
ALTER TABLE channels ADD COLUMN comment_instructions text NOT NULL DEFAULT '';

CREATE TABLE comment_rules (
    channel_id   uuid NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    -- Facebook post id, as it appears in the feed webhook ("<page>_<post>").
    post_id      text NOT NULL,
    enabled      boolean NOT NULL DEFAULT false,
    instructions text NOT NULL DEFAULT '',
    -- The post's own text, so the assistant knows what people are commenting on.
    post_text    text NOT NULL DEFAULT '',
    updated_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (channel_id, post_id)
);
