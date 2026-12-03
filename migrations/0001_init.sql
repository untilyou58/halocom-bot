CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE tenants (
    id         uuid PRIMARY KEY,
    name       text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE api_keys (
    id         uuid PRIMARY KEY,
    tenant_id  uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    key_hash   text NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz
);

CREATE TABLE notebooks (
    id           uuid PRIMARY KEY,
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    name         text NOT NULL,
    -- Chỉ dẫn riêng của shop (giọng điệu, kịch bản sale...), ghép vào system prompt.
    instructions text NOT NULL DEFAULT '',
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX notebooks_tenant_idx ON notebooks (tenant_id);

CREATE TABLE sources (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('file', 'url', 'text')),
    title       text NOT NULL,
    origin      text,
    status      text NOT NULL DEFAULT 'processing' CHECK (status IN ('processing', 'ready', 'failed')),
    error       text,
    chunk_count integer NOT NULL DEFAULT 0,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX sources_notebook_idx ON sources (notebook_id);

-- Chưa tạo index ANN: tìm kiếm luôn lọc theo notebook_id nên quét chính xác
-- trong một notebook vẫn nhanh. Khi một notebook vượt ~100k chunk thì thêm HNSW.
CREATE TABLE chunks (
    id          bigserial PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    source_id   uuid NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    ordinal     integer NOT NULL,
    content     text NOT NULL,
    embedding   vector(1024) NOT NULL
);
CREATE INDEX chunks_notebook_idx ON chunks (notebook_id);
CREATE INDEX chunks_source_idx ON chunks (source_id);

CREATE TABLE conversations (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    -- ID phía kênh ngoài (PSID Messenger, user id Zalo...) để nối hội thoại.
    external_id text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (notebook_id, external_id)
);

CREATE TABLE messages (
    id              bigserial PRIMARY KEY,
    conversation_id uuid NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    role            text NOT NULL CHECK (role IN ('user', 'assistant')),
    content         text NOT NULL,
    citations       jsonb NOT NULL DEFAULT '[]',
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX messages_conversation_idx ON messages (conversation_id, id);
