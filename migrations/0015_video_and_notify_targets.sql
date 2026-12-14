-- Tự dựng video: footage shop tải lên cho từng cảnh, việc dựng do video-worker làm,
-- và các bản dựng xuất ra.

-- Một đoạn footage (một take) của một video trong lịch.
CREATE TABLE video_clips (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    item_id     uuid NOT NULL REFERENCES content_items (id) ON DELETE CASCADE,
    -- Cảnh trong kịch bản (0 là cảnh đầu). NULL: cảnh phụ (b-roll) cho AI tự chèn.
    scene       integer,
    -- 'clip' là footage; 'music' là nhạc nền shop tự tải lên.
    kind        text NOT NULL DEFAULT 'clip' CHECK (kind IN ('clip', 'music')),
    filename    text NOT NULL DEFAULT '',
    ext         text NOT NULL DEFAULT 'mp4',
    size_bytes  bigint NOT NULL,
    received    bigint NOT NULL DEFAULT 0,
    status      text NOT NULL DEFAULT 'uploading' CHECK (status IN ('uploading', 'ready', 'failed')),
    -- Điền bởi worker khi đọc file (ffprobe): thời lượng, khổ hình...
    probe       jsonb,
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX video_clips_item_idx ON video_clips (item_id, scene, created_at);

-- Hàng đợi việc dựng. Worker lấy việc bằng FOR UPDATE SKIP LOCKED.
--   edit:   dựng từ đầu (nghe, xem, AI dựng, kiểm tra, xuất bản cuối)
--   revise: AI sửa bản dựng gần nhất theo `feedback` rồi xuất lại
--   render: xuất lại theo `edl` người dùng đã sửa tay (không gọi AI)
CREATE TABLE video_jobs (
    id           uuid PRIMARY KEY,
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    item_id      uuid NOT NULL REFERENCES content_items (id) ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('edit', 'revise', 'render')),
    status       text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'done', 'failed', 'cancelled')),
    -- Bước đang làm (prepare, listen, look, edit, draft, check, final) và % ước tính.
    stage        text NOT NULL DEFAULT '',
    progress     integer NOT NULL DEFAULT 0,
    -- Tuỳ chọn khi tạo: { "music": "none|calm|upbeat|<clip id>", "feedback": "...", "edl": {...} }
    options      jsonb NOT NULL DEFAULT '{}',
    -- Lỗi hiển thị cho người dùng (tiếng Việt).
    error        text,
    -- Số đo tài nguyên từng bước và chi phí AI, để cân đối chi phí.
    metrics      jsonb NOT NULL DEFAULT '{}',
    attempts     integer NOT NULL DEFAULT 0,
    created_by   uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    started_at   timestamptz,
    heartbeat_at timestamptz,
    finished_at  timestamptz,
    -- Đã báo cho người dùng biết việc xong/lỗi chưa (notify.rs).
    notified_at  timestamptz
);
CREATE INDEX video_jobs_queue_idx ON video_jobs (created_at) WHERE status = 'queued';
CREATE INDEX video_jobs_item_idx ON video_jobs (item_id, created_at DESC);
CREATE INDEX video_jobs_tenant_idx ON video_jobs (tenant_id, created_at);

-- Một bản dựng đã xuất. Bản mới nhất của một video là bản người dùng thấy.
CREATE TABLE video_renders (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    item_id     uuid NOT NULL REFERENCES content_items (id) ON DELETE CASCADE,
    job_id      uuid REFERENCES video_jobs (id) ON DELETE SET NULL,
    -- Bản dựng (EDL) đã dùng: để sửa tay hoặc nhờ AI sửa tiếp.
    edl         jsonb NOT NULL,
    duration_s  real NOT NULL DEFAULT 0,
    size_bytes  bigint NOT NULL DEFAULT 0,
    -- Kết quả kiểm tra kỹ thuật (khổ hình, âm lượng...) và nhận xét của AI.
    checks      jsonb NOT NULL DEFAULT '{}',
    review      jsonb NOT NULL DEFAULT '{}',
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX video_renders_item_idx ON video_renders (item_id, created_at DESC);

-- Nơi nhận thông báo: chọn được nhận gì, gửi qua Trang nào, và nhóm Telegram.
ALTER TABLE notify_targets
    -- Trang Facebook gửi tin. NULL: Trang nhắc lịch của nền tảng; có giá trị: Trang của shop.
    ADD COLUMN page_id    text,
    -- Loại thông báo nhận qua nơi này.
    ADD COLUMN kinds      text[] NOT NULL DEFAULT '{shoot,publish,digest,video}',
    -- Telegram: 'private' (tài khoản riêng) hoặc 'group' (nhóm chat).
    ADD COLUMN chat_type  text NOT NULL DEFAULT 'private',
    ADD COLUMN paused     boolean NOT NULL DEFAULT false,
    -- Lỗi gửi gần nhất, để người dùng biết vì sao không nhận được (ví dụ bot bị xoá khỏi nhóm).
    ADD COLUMN last_error    text,
    ADD COLUMN last_error_at timestamptz,
    ADD COLUMN last_sent_at  timestamptz;

-- Một tài khoản Messenger có PSID khác nhau theo từng Trang, nên địa chỉ gồm cả Trang.
ALTER TABLE notify_targets DROP CONSTRAINT notify_targets_user_id_channel_address_key;
CREATE UNIQUE INDEX notify_targets_unique_idx ON notify_targets (user_id, channel, address, COALESCE(page_id, ''));

ALTER TABLE notify_links ADD COLUMN page_id text;
