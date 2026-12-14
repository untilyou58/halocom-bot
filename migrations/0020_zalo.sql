-- Zalo Official Account channels. A connected OA is one `channels` row with
-- kind 'zalo': external_id is the OA id, access_token the OA access token
-- (valid 25 hours), refresh_token the single-use refresh token (3 months).
ALTER TABLE channels DROP CONSTRAINT IF EXISTS channels_kind_check;
ALTER TABLE channels ADD CONSTRAINT channels_kind_check CHECK (kind IN ('messenger', 'zalo'));
ALTER TABLE channels ADD COLUMN refresh_token text;
ALTER TABLE channels ADD COLUMN token_expires_at timestamptz;
-- Set when the token could not be renewed: the shop has to connect again.
ALTER TABLE channels ADD COLUMN token_error text;
ALTER TABLE channels ADD COLUMN avatar text;

-- What Zalo tells us about each person who talks to or follows a connected OA.
-- Keyed by OA, because Zalo user ids are different for every OA.
CREATE TABLE zalo_users (
    oa_id          text NOT NULL,
    user_id        text NOT NULL,
    tenant_id      uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    user_id_by_app text,
    display_name   text,
    avatar         text,
    is_follower    boolean,
    followed_at    timestamptz,
    unfollowed_at  timestamptz,
    -- What the person chose to share (name, phone, address...): from their
    -- profile or the "request user info" form (event user_submit_info).
    shared_info    jsonb NOT NULL DEFAULT '{}',
    profile_at     timestamptz,
    last_message_at timestamptz,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (oa_id, user_id)
);
CREATE INDEX zalo_users_tenant_idx ON zalo_users (tenant_id);
