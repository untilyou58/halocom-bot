-- Lịch sử "Dạy AI", để chủ shop xem lại đã dạy gì và AI đã đổi gì.
-- role 'reset' đánh dấu "Bắt đầu lại": trợ lý dạy chỉ đọc các lượt sau mốc cuối cùng.
CREATE TABLE train_messages (
    id          bigserial PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    notebook_id uuid NOT NULL REFERENCES notebooks (id) ON DELETE CASCADE,
    role        text NOT NULL CHECK (role IN ('user', 'assistant', 'reset')),
    content     text NOT NULL DEFAULT '',
    changes     jsonb NOT NULL DEFAULT '[]',
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX train_messages_notebook_idx ON train_messages (notebook_id, id);
