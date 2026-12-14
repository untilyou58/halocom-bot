-- Every comment the Page receives, and what the assistant did with it.
-- status: off (post not turned on), pending, replied, skipped (the assistant chose
-- not to answer), failed (Facebook or the model errored), limited (quota or rate limit).
CREATE TABLE comment_log (
    id          bigserial PRIMARY KEY,
    channel_id  uuid NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    comment_id  text NOT NULL,
    post_id     text NOT NULL,
    parent_id   text,
    from_id     text NOT NULL,
    from_name   text,
    message     text NOT NULL,
    status      text NOT NULL CHECK (status IN ('off', 'pending', 'replied', 'skipped', 'failed', 'limited')),
    reply       text,
    error       text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    replied_at  timestamptz,
    UNIQUE (channel_id, comment_id)
);
CREATE INDEX comment_log_notebook_idx ON comment_log (notebook_id, created_at DESC);
CREATE INDEX comment_log_post_idx ON comment_log (channel_id, post_id);
