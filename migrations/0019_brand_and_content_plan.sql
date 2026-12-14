-- Hồ sơ kênh (branding), lộ trình nội dung, chiến dịch, tệp khách, rào chắn và vòng học.
-- Xem PHUONG-AN-BRANDING-CONTENT.md.

-- Hồ sơ phong cách kênh. Bản test: mỗi shop đúng một hồ sơ.
CREATE TABLE brand_profiles (
    id              uuid PRIMARY KEY,
    tenant_id       uuid NOT NULL UNIQUE REFERENCES tenants (id) ON DELETE CASCADE,
    -- AI có kiến thức (giá, khoá học) dùng khi viết kịch bản cho kênh này.
    notebook_id     uuid REFERENCES notebooks (id) ON DELETE SET NULL,
    -- Fanpage đã nối, để tự lấy bài và số liệu.
    page_id         text,
    -- Gói ngành trong src/library (lai-xe, chung).
    industry        text NOT NULL DEFAULT 'chung',
    primary_style   text NOT NULL DEFAULT '',
    secondary_style text,
    -- Nhân vật, định vị, giọng, cấu trúc, nhận diện, trụ cột, quy tắc (xem brand.rs).
    profile         jsonb NOT NULL DEFAULT '{}',
    -- Hiện trạng kênh: số liệu tự lấy và thầy nhập, mục tiêu 3 tháng.
    channel         jsonb NOT NULL DEFAULT '{}',
    stage           text CHECK (stage IN ('foundation', 'trust', 'convert')),
    -- Nhận xét của AI về mức sẵn sàng và mục tiêu.
    stage_note      text NOT NULL DEFAULT '',
    status          text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'confirmed')),
    -- "Điều AI đã học" từ chỗ thầy sửa: [{ "id", "text", "created_at" }]. Thầy sửa, xoá được.
    learned         jsonb NOT NULL DEFAULT '[]',
    -- Kịch bản đã duyệt dùng làm ví dụ cho AI (tối đa 5).
    examples        uuid[] NOT NULL DEFAULT '{}',
    version         integer NOT NULL DEFAULT 1,
    synced_at       timestamptz,
    sync_error      text,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Mỗi lần lưu hồ sơ là một phiên bản, để xem lại và khôi phục.
CREATE TABLE brand_profile_versions (
    id          bigserial PRIMARY KEY,
    profile_id  uuid NOT NULL REFERENCES brand_profiles (id) ON DELETE CASCADE,
    version     integer NOT NULL,
    snapshot    jsonb NOT NULL,
    note        text NOT NULL DEFAULT '',
    changed_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX brand_profile_versions_idx ON brand_profile_versions (profile_id, version DESC);

-- Chiến dịch, ưu đãi (chế độ A). Nguồn duy nhất cho giá trong kịch bản, cùng kho kiến thức.
CREATE TABLE content_campaigns (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    code        text NOT NULL,
    name        text NOT NULL,
    offer       text NOT NULL DEFAULT '',
    applies_to  text NOT NULL DEFAULT '',
    -- [{ "label": "Học phí hạng B", "amount": 18500000 }]
    prices      jsonb NOT NULL DEFAULT '[]',
    gifts       text NOT NULL DEFAULT '',
    conditions  text NOT NULL DEFAULT '',
    starts_on   date,
    ends_on     date,
    goal        text NOT NULL DEFAULT 'inbox' CHECK (goal IN ('inbox', 'leads', 'awareness')),
    archived    boolean NOT NULL DEFAULT false,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, code)
);

-- Tệp khách mục tiêu của shop (chế độ B).
CREATE TABLE audience_segments (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    -- Mẫu gốc trong gói ngành, nếu chép từ đó.
    preset      text,
    name        text NOT NULL,
    description text NOT NULL DEFAULT '',
    pains       jsonb NOT NULL DEFAULT '[]',
    needs       jsonb NOT NULL DEFAULT '[]',
    questions   jsonb NOT NULL DEFAULT '[]',
    barriers    jsonb NOT NULL DEFAULT '[]',
    angles      jsonb NOT NULL DEFAULT '[]',
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX audience_segments_tenant_idx ON audience_segments (tenant_id);

-- Lộ trình: một lần lập kế hoạch 7, 14 hoặc 30 ngày. Ý tưởng nằm trong `ideas` cho tới khi duyệt.
CREATE TABLE content_plans (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    profile_id  uuid NOT NULL REFERENCES brand_profiles (id) ON DELETE CASCADE,
    mode        text NOT NULL CHECK (mode IN ('campaign', 'audience', 'brand')),
    campaign_id uuid REFERENCES content_campaigns (id) ON DELETE SET NULL,
    segment_id  uuid REFERENCES audience_segments (id) ON DELETE SET NULL,
    days        integer NOT NULL CHECK (days IN (7, 14, 30)),
    per_week    integer NOT NULL CHECK (per_week BETWEEN 1 AND 14),
    starts_on   date NOT NULL,
    focus       text NOT NULL DEFAULT '',
    template_ids text[] NOT NULL DEFAULT '{}',
    -- Tỷ lệ trụ cột dùng cho lộ trình này: [{ "key", "name", "share" }]
    mix         jsonb NOT NULL DEFAULT '[]',
    ideas       jsonb NOT NULL DEFAULT '[]',
    rationale   text NOT NULL DEFAULT '',
    -- Cảnh báo của code khi kiểm lộ trình (tỷ lệ lệch, trùng dạng liền nhau...).
    warnings    jsonb NOT NULL DEFAULT '[]',
    status      text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'approved', 'archived')),
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    approved_at timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX content_plans_tenant_idx ON content_plans (tenant_id, created_at DESC);

-- Mẫu content shop tự lưu (mẫu gốc nằm trong gói ngành).
CREATE TABLE content_templates (
    id          uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    name        text NOT NULL,
    pillar      text NOT NULL DEFAULT '',
    formula     jsonb NOT NULL DEFAULT '{}',
    origin      text NOT NULL DEFAULT 'approved_script' CHECK (origin IN ('approved_script', 'owner')),
    item_id     uuid REFERENCES content_items (id) ON DELETE SET NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX content_templates_tenant_idx ON content_templates (tenant_id);

-- Lịch sử sửa kịch bản: nguyên liệu cho "Điều AI đã học".
CREATE TABLE script_revisions (
    id          bigserial PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    item_id     uuid NOT NULL REFERENCES content_items (id) ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('owner_edit', 'ai_instruction', 'template_swap', 'regenerate', 'generate')),
    instruction text NOT NULL DEFAULT '',
    before      jsonb NOT NULL DEFAULT '{}',
    after       jsonb NOT NULL DEFAULT '{}',
    user_id     uuid REFERENCES users (id) ON DELETE SET NULL,
    learned_at  timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX script_revisions_item_idx ON script_revisions (item_id, id DESC);
CREATE INDEX script_revisions_learn_idx ON script_revisions (tenant_id, id) WHERE learned_at IS NULL;

-- Bài trên Fanpage, kéo qua Graph API và cập nhật số liệu mỗi ngày.
CREATE TABLE channel_posts (
    tenant_id      uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    page_id        text NOT NULL,
    post_id        text NOT NULL,
    video_id       text,
    created_time   timestamptz NOT NULL,
    message        text NOT NULL DEFAULT '',
    permalink      text NOT NULL DEFAULT '',
    status_type    text NOT NULL DEFAULT '',
    is_reel        boolean NOT NULL DEFAULT false,
    length_seconds real,
    views          integer,
    viewers        integer,
    avg_watch_seconds real,
    replays        integer,
    clicks         integer,
    reactions      integer NOT NULL DEFAULT 0,
    comments       integer NOT NULL DEFAULT 0,
    shares         integer NOT NULL DEFAULT 0,
    -- Video trong lịch mà bài này là bản đăng.
    item_id        uuid REFERENCES content_items (id) ON DELETE SET NULL,
    fetched_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (page_id, post_id)
);
CREATE INDEX channel_posts_tenant_idx ON channel_posts (tenant_id, created_time DESC);
CREATE INDEX channel_posts_item_idx ON channel_posts (item_id);

-- Kết quả sau đăng của một video trong lịch. Mỗi lần cập nhật là một dòng; dòng mới nhất là số hiện tại.
CREATE TABLE content_results (
    id          bigserial PRIMARY KEY,
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    item_id     uuid NOT NULL REFERENCES content_items (id) ON DELETE CASCADE,
    platform    text NOT NULL,
    source      text NOT NULL DEFAULT 'manual' CHECK (source IN ('manual', 'facebook')),
    views       integer,
    avg_watch_seconds real,
    likes       integer,
    comments    integer,
    shares      integer,
    saves       integer,
    inbox       integer,
    leads       integer,
    note        text NOT NULL DEFAULT '',
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    measured_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX content_results_item_idx ON content_results (item_id, platform, measured_at DESC);

-- Video trong lịch: thêm phần lộ trình, kịch bản và duyệt. Các cột cũ giữ nguyên.
ALTER TABLE content_items
    ADD COLUMN profile_id    uuid REFERENCES brand_profiles (id) ON DELETE SET NULL,
    ADD COLUMN plan_id       uuid REFERENCES content_plans (id) ON DELETE SET NULL,
    ADD COLUMN campaign_id   uuid REFERENCES content_campaigns (id) ON DELETE SET NULL,
    ADD COLUMN segment_id    uuid REFERENCES audience_segments (id) ON DELETE SET NULL,
    ADD COLUMN goal          text CHECK (goal IN ('brand', 'engage', 'enroll')),
    ADD COLUMN pillar        text NOT NULL DEFAULT '',
    ADD COLUMN difficulty    smallint CHECK (difficulty BETWEEN 1 AND 3),
    ADD COLUMN template_ids  text[] NOT NULL DEFAULT '{}',
    ADD COLUMN series_key    text,
    ADD COLUMN series_order  integer,
    -- Câu hỏi phỏng vấn nhanh và câu trả lời của thầy: { "questions": [...], "answers": {...} }
    ADD COLUMN interview     jsonb NOT NULL DEFAULT '{}',
    ADD COLUMN script_status text NOT NULL DEFAULT 'draft' CHECK (script_status IN ('draft', 'review', 'approved')),
    -- Kết quả rào chắn: { "issues": [...], "acknowledged": [...], "checked_at" }
    ADD COLUMN checks        jsonb NOT NULL DEFAULT '{}',
    ADD COLUMN approved_by   uuid REFERENCES users (id) ON DELETE SET NULL,
    ADD COLUMN approved_at   timestamptz;
CREATE INDEX content_items_plan_idx ON content_items (plan_id);
