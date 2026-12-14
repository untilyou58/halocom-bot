use std::env;

/// Must match `vector(1024)` in migrations/0001_init.sql.
pub const EMBED_DIM: usize = 1024;

pub struct Config {
    pub database_url: String,
    pub bind_addr: String,
    pub admin_token: String,
    pub anthropic_api_key: String,
    pub llm_model: String,
    pub llm_effort: String,
    pub embed_provider: String,
    pub embed_base_url: String,
    pub embed_model: String,
    pub embed_api_key: String,
    /// App ID of the platform's Facebook App; with the secret it enables "Connect with Facebook".
    pub fb_app_id: String,
    pub fb_app_secret: String,
    /// Facebook Login for Business configuration ID. When set, the sign-in dialog uses it instead of `scope`.
    pub fb_login_config_id: String,
    /// Public address of this server (https://...), for OAuth redirects. Empty: taken from the request.
    pub public_url: String,
    /// Shown on the privacy, terms and data-deletion pages.
    pub contact_email: String,
    pub fb_verify_token: String,
    pub fb_graph_url: String,
    /// Follow-ups go out only between these hours, Vietnam time (from inclusive, until exclusive).
    pub followup_from_hour: u32,
    pub followup_until_hour: u32,
    /// Seconds to wait after a Messenger message for the customer to finish typing the rest.
    pub reply_wait_seconds: u64,
    /// Model and effort for the content planner (scripts need more care than chat replies).
    pub planner_model: String,
    pub planner_effort: String,
    /// Planner and script-rewrite turns a shop may use per calendar month.
    pub content_ai_monthly_limit: i64,
    /// Platform-owned Facebook Page that sends reminders to shop staff on Messenger.
    /// Use a Page of its own: messages to it never reach a shop's AI.
    pub notify_page_id: String,
    pub notify_page_token: String,
    /// Telegram bot that sends reminders (from @BotFather). Polled, so no public URL is needed.
    pub telegram_bot_token: String,
    /// Overridable for tests; normally https://api.telegram.org and https://api.resend.com.
    pub telegram_api_url: String,
    pub resend_api_url: String,
    /// Resend (resend.com) API key and sender, for reminder emails.
    pub resend_api_key: String,
    pub email_from: String,
    /// Shared with video-worker: uploaded footage and finished videos.
    pub media_dir: String,
}

fn var(name: &str, default: &str) -> String {
    env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let admin_token = var("ADMIN_TOKEN", "");
        anyhow::ensure!(!admin_token.is_empty(), "ADMIN_TOKEN must be set");
        let database_url = var("DATABASE_URL", "");
        anyhow::ensure!(!database_url.is_empty(), "DATABASE_URL must be set");
        Ok(Self {
            database_url,
            bind_addr: var("BIND_ADDR", "0.0.0.0:8787"),
            admin_token,
            anthropic_api_key: var("ANTHROPIC_API_KEY", ""),
            llm_model: var("LLM_MODEL", "claude-opus-5-5"),
            llm_effort: var("LLM_EFFORT", "low"),
            embed_provider: var("EMBED_PROVIDER", "voyage"),
            embed_base_url: var("EMBED_BASE_URL", "https://api.voyageai.com/v1"),
            embed_model: var("EMBED_MODEL", "voyage-3.5"),
            embed_api_key: var("EMBED_API_KEY", ""),
            fb_app_id: var("FB_APP_ID", ""),
            fb_app_secret: var("FB_APP_SECRET", ""),
            fb_login_config_id: var("FB_LOGIN_CONFIG_ID", ""),
            public_url: var("PUBLIC_URL", ""),
            contact_email: var("CONTACT_EMAIL", ""),
            fb_verify_token: var("FB_VERIFY_TOKEN", ""),
            fb_graph_url: var("FB_GRAPH_URL", "https://graph.facebook.com"),
            followup_from_hour: var("FOLLOWUP_FROM_HOUR", "8").parse().unwrap_or(8),
            followup_until_hour: var("FOLLOWUP_UNTIL_HOUR", "21").parse().unwrap_or(21),
            reply_wait_seconds: var("REPLY_WAIT_SECONDS", "6").parse().unwrap_or(6),
            planner_model: var("PLANNER_MODEL", &var("LLM_MODEL", "claude-opus-5-5")),
            planner_effort: var("PLANNER_EFFORT", "medium"),
            content_ai_monthly_limit: var("CONTENT_AI_MONTHLY_LIMIT", "300").parse().unwrap_or(300),
            notify_page_id: var("NOTIFY_PAGE_ID", ""),
            notify_page_token: var("NOTIFY_PAGE_TOKEN", ""),
            telegram_bot_token: var("TELEGRAM_BOT_TOKEN", ""),
            telegram_api_url: var("TELEGRAM_API_URL", "https://api.telegram.org"),
            resend_api_url: var("RESEND_API_URL", "https://api.resend.com"),
            resend_api_key: var("RESEND_API_KEY", ""),
            email_from: var("EMAIL_FROM", ""),
            media_dir: var("MEDIA_DIR", "/media"),
        })
    }
}
