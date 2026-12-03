-- Platform management: shop status and quota, admin accounts, named API keys.
ALTER TABLE tenants
    ADD COLUMN status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended')),
    -- AI replies the shop may use per calendar month.
    ADD COLUMN monthly_message_limit integer NOT NULL DEFAULT 3000;
ALTER TABLE users ADD COLUMN is_admin boolean NOT NULL DEFAULT false;
ALTER TABLE api_keys
    ADD COLUMN name text NOT NULL DEFAULT 'API key',
    ADD COLUMN hint text NOT NULL DEFAULT '';

CREATE TABLE usage_monthly (
    tenant_id uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    month     date NOT NULL,
    replies   integer NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, month)
);

ALTER TABLE notebooks
    -- Secret part of the public chat link; NULL when the link is off.
    ADD COLUMN public_token text UNIQUE,
    ADD COLUMN disclose_ai boolean NOT NULL DEFAULT true;

-- Full text of pasted or taught notes, so they can be shown and rewritten.
ALTER TABLE sources ADD COLUMN content text;

-- Who wrote an assistant-side message: the AI or a staff member.
ALTER TABLE messages ADD COLUMN sender text NOT NULL DEFAULT 'ai' CHECK (sender IN ('ai', 'staff'));

-- Customers who asked to be contacted or signed up (recorded by the create_lead tool).
CREATE TABLE leads (
    id              uuid PRIMARY KEY,
    tenant_id       uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id     uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    conversation_id uuid REFERENCES conversations (id) ON DELETE SET NULL,
    name            text NOT NULL,
    phone           text NOT NULL,
    interest        text NOT NULL DEFAULT '',
    note            text,
    status          text NOT NULL DEFAULT 'new' CHECK (status IN ('new', 'contacted', 'done')),
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX leads_notebook_idx ON leads (notebook_id, created_at DESC);
CREATE INDEX conversations_tenant_idx ON conversations (tenant_id);
