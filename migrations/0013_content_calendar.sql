-- Lịch nội dung: mỗi dòng là một video shop định làm, kèm kịch bản AI viết.
CREATE TABLE content_items (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    -- AI có kiến thức dùng để viết kịch bản (sản phẩm, giá...). NULL khi chưa chọn.
    notebook_id uuid REFERENCES notebooks (id) ON DELETE SET NULL,
    title       text NOT NULL,
    format      text NOT NULL DEFAULT '',
    platforms   text[] NOT NULL DEFAULT '{}',
    status      text NOT NULL DEFAULT 'planned'
                CHECK (status IN ('idea', 'planned', 'shot', 'edited', 'posted', 'skipped')),
    shoot_at    timestamptz,
    publish_at  timestamptz,
    brief       text NOT NULL DEFAULT '',
    script      jsonb NOT NULL DEFAULT '{}',
    notes       text NOT NULL DEFAULT '',
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX content_items_publish_idx ON content_items (tenant_id, publish_at);
CREATE INDEX content_items_shoot_idx ON content_items (tenant_id, shoot_at);

-- Cách mỗi người muốn được nhắc.
ALTER TABLE users
    ADD COLUMN remind_lead_minutes integer NOT NULL DEFAULT 60 CHECK (remind_lead_minutes BETWEEN 0 AND 2880),
    ADD COLUMN daily_digest boolean NOT NULL DEFAULT true,
    ADD COLUMN digest_hour integer NOT NULL DEFAULT 8 CHECK (digest_hour BETWEEN 0 AND 23),
    ADD COLUMN digest_sent_on date;

-- Một lời nhắc cho một người về một việc (quay hoặc đăng) của một video.
-- Các lời nhắc tới hạn cùng lúc của một người được gửi chung một tin, cùng batch_id.
CREATE TABLE reminders (
    id         uuid PRIMARY KEY,
    tenant_id  uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    item_id    uuid NOT NULL REFERENCES content_items (id) ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('shoot', 'publish')),
    -- Giờ quay/đăng mà lời nhắc nói tới. Đổi giờ thì có lời nhắc mới; giữ nguyên giờ
    -- thì không nhắc lại lần nữa dù video được sửa.
    event_at   timestamptz NOT NULL,
    due_at     timestamptz NOT NULL,
    -- Nhắc lại do người dùng bấm "1 giờ nữa": không bị tính lại khi sửa giờ của video.
    snoozed    boolean NOT NULL DEFAULT false,
    status     text NOT NULL DEFAULT 'pending'
               CHECK (status IN ('pending', 'sending', 'sent', 'failed', 'cancelled', 'skipped')),
    attempts   integer NOT NULL DEFAULT 0,
    batch_id   uuid,
    deliveries jsonb NOT NULL DEFAULT '[]',
    sent_at    timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX reminders_due_idx ON reminders (due_at) WHERE status = 'pending';
CREATE INDEX reminders_item_idx ON reminders (item_id, user_id, kind);
CREATE INDEX reminders_batch_idx ON reminders (batch_id);

-- Nơi nhận nhắc của mỗi người ngoài ứng dụng: Messenger (PSID với Trang thông báo
-- của nền tảng), Telegram (chat id) hoặc email.
CREATE TABLE notify_targets (
    id              uuid PRIMARY KEY,
    tenant_id       uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    user_id         uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel         text NOT NULL CHECK (channel IN ('messenger', 'telegram', 'email')),
    address         text NOT NULL,
    label           text NOT NULL DEFAULT '',
    -- Messenger chỉ cho Trang nhắn trong 24 giờ kể từ tin cuối người đó gửi.
    last_inbound_at timestamptz,
    -- Lần cuối hỏi người dùng có muốn tiếp tục nhận nhắc qua Messenger không.
    renew_asked_at  timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, channel, address)
);
CREATE INDEX notify_targets_address_idx ON notify_targets (channel, address);

-- Mã dùng một lần để nối Messenger/Telegram, hoặc mã xác nhận email. Chỉ lưu SHA-256.
CREATE TABLE notify_links (
    code_hash  text PRIMARY KEY,
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel    text NOT NULL CHECK (channel IN ('messenger', 'telegram', 'email')),
    address    text,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Thông báo trong ứng dụng (luôn có, kể cả khi chưa nối kênh nào).
CREATE TABLE notifications (
    id         bigserial PRIMARY KEY,
    tenant_id  uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    item_id    uuid REFERENCES content_items (id) ON DELETE SET NULL,
    title      text NOT NULL,
    body       text NOT NULL DEFAULT '',
    read_at    timestamptz,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX notifications_user_idx ON notifications (user_id, id DESC);

-- Trò chuyện với trợ lý lên lịch. 'reset' đánh dấu "Bắt đầu lại" như train_messages.
CREATE TABLE planner_messages (
    id         bigserial PRIMARY KEY,
    tenant_id  uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    user_id    uuid REFERENCES users (id) ON DELETE SET NULL,
    role       text NOT NULL CHECK (role IN ('user', 'assistant', 'reset')),
    content    text NOT NULL DEFAULT '',
    changes    jsonb NOT NULL DEFAULT '[]',
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX planner_messages_tenant_idx ON planner_messages (tenant_id, id);

-- Token AI đã dùng theo tính năng, để biết mỗi việc tốn bao nhiêu.
CREATE TABLE ai_usage (
    id                bigserial PRIMARY KEY,
    tenant_id         uuid REFERENCES tenants (id) ON DELETE CASCADE,
    feature           text NOT NULL,
    -- Một lượt người dùng có thể gọi model nhiều lần (khi AI dùng công cụ); hạn mức đếm theo lượt.
    turn_id           uuid,
    model             text NOT NULL,
    input_tokens      integer NOT NULL DEFAULT 0,
    output_tokens     integer NOT NULL DEFAULT 0,
    cache_read_tokens integer NOT NULL DEFAULT 0,
    duration_ms       integer NOT NULL DEFAULT 0,
    created_at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ai_usage_tenant_idx ON ai_usage (tenant_id, created_at);
