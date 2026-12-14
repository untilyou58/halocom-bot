-- Platform settings the admin edits in the web app. A row overrides the
-- matching .env value; no row means the .env value (or its default) is used.
CREATE TABLE platform_settings (
    key        text PRIMARY KEY,
    value      text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
