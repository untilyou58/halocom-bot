-- Set when the assistant hands the conversation to staff. While set, channel
-- webhooks record incoming messages but the bot stays silent.
ALTER TABLE conversations ADD COLUMN handoff_at timestamptz;

CREATE TABLE orders (
    id              uuid PRIMARY KEY,
    tenant_id       uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id     uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    conversation_id uuid REFERENCES conversations (id) ON DELETE SET NULL,
    code            text NOT NULL UNIQUE,
    -- [{"name", "quantity", "unit_price"}], prices in VND as the assistant read
    -- them from the shop's documents. Staff confirm before fulfilling.
    items           jsonb NOT NULL,
    subtotal        bigint NOT NULL,
    shipping_fee    bigint,
    total           bigint NOT NULL,
    recipient_name  text NOT NULL,
    phone           text NOT NULL,
    address         text NOT NULL,
    payment_method  text,
    note            text,
    status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'confirmed', 'cancelled')),
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX orders_notebook_idx ON orders (notebook_id, created_at DESC);

CREATE TABLE channels (
    id           uuid PRIMARY KEY,
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id  uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('messenger')),
    -- Facebook Page id.
    external_id  text NOT NULL,
    access_token text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (kind, external_id)
);

-- Platform message ids already handled; webhooks are delivered at least once.
CREATE TABLE channel_events (
    id         text PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now()
);
