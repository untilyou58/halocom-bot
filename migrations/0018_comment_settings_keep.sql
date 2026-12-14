-- Comment settings and history belong to the Facebook Page, not to one connection:
-- disconnecting and reconnecting a Page must not lose them.
CREATE TABLE comment_pages (
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    page_id      text NOT NULL,
    instructions text NOT NULL DEFAULT '',
    PRIMARY KEY (tenant_id, page_id)
);
INSERT INTO comment_pages (tenant_id, page_id, instructions)
SELECT tenant_id, external_id, comment_instructions FROM channels WHERE comment_instructions <> ''
ON CONFLICT DO NOTHING;
ALTER TABLE channels DROP COLUMN comment_instructions;

ALTER TABLE comment_rules ADD COLUMN page_id text;
UPDATE comment_rules r SET page_id = c.external_id FROM channels c WHERE c.id = r.channel_id;
DELETE FROM comment_rules WHERE page_id IS NULL;
ALTER TABLE comment_rules ALTER COLUMN page_id SET NOT NULL;
ALTER TABLE comment_rules DROP COLUMN channel_id;
ALTER TABLE comment_rules ADD PRIMARY KEY (tenant_id, page_id, post_id);
-- Set when Facebook reports the post deleted; the rule and its history stay.
ALTER TABLE comment_rules ADD COLUMN removed_at timestamptz;

ALTER TABLE comment_log ADD COLUMN page_id text;
UPDATE comment_log l SET page_id = c.external_id FROM channels c WHERE c.id = l.channel_id;
DELETE FROM comment_log WHERE page_id IS NULL;
ALTER TABLE comment_log ALTER COLUMN page_id SET NOT NULL;
ALTER TABLE comment_log DROP COLUMN channel_id;
ALTER TABLE comment_log ADD CONSTRAINT comment_log_page_comment_key UNIQUE (page_id, comment_id);
CREATE INDEX comment_log_page_post_idx ON comment_log (tenant_id, page_id, post_id);
-- Set when Facebook reports the comment deleted; the entry stays.
ALTER TABLE comment_log ADD COLUMN removed_at timestamptz;
