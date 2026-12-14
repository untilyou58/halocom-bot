"""Environment configuration and fixed constants."""
import os

FPS = 30
OUT_W, OUT_H = 1080, 1920
DRAFT_W, DRAFT_H = 540, 960
CAPTION_FONT = "Be Vietnam Pro ExtraBold"
END_CARD_S = 2.0
HOOK_MAX = 28
CTA_MAX = 40
MAX_FOOTAGE_S = 30 * 60
MAX_OUTPUT_S = 90.0
LOOK_MAX_IMAGES = 250
LOOK_FRAME_H = 512
STAGES = ["prepare", "listen", "look", "edit", "draft", "check", "final"]

# Server cost estimate: a 127 USD/month 8-vCPU box (Hetzner CCX33) busy 70% of the time
# gives 127 / (8 * 30 * 86400 * 0.7) = 0.0000087 USD per CPU-second.
SERVER_USD_PER_CPU_S = 0.0000087

# USD per million tokens: (input, output, cache read). Anthropic first-party prices.
PRICES = {
    "claude-opus-5-5": (4.0, 20.0, 0.20),
    "claude-sonnet-5-5": (2.0, 10.0, 0.10),
    "claude-haiku-5-5": (0.10, 0.50, 0.01),
}
DEFAULT_PRICE = (4.0, 20.0, 0.20)

ANTHROPIC_URL = os.environ.get("ANTHROPIC_URL", "https://api.anthropic.com/v1/messages")
ANTHROPIC_VERSION = "2026-10-21"

DEFAULT_MODELS = {
    "video_edit_model": ("VIDEO_EDIT_MODEL", "claude-opus-5-5"),
    "video_look_model": ("VIDEO_LOOK_MODEL", "claude-haiku-5-5"),
    "video_check_model": ("VIDEO_CHECK_MODEL", "claude-sonnet-5-5"),
}


def env_int(name, default):
    try:
        return int(os.environ.get(name, "") or default)
    except ValueError:
        return default


DATABASE_URL = os.environ.get("DATABASE_URL", "")
MEDIA_DIR = os.environ.get("MEDIA_DIR", "/media")
WHISPER_CACHE = os.environ.get("WHISPER_CACHE", "/models")
WHISPER_MODEL = os.environ.get("WHISPER_MODEL", "large-v3-turbo")
THREADS = env_int("WORKER_THREADS", os.cpu_count() or 4)
FINAL_PRESET = os.environ.get("FINAL_PRESET", "medium")
NO_AI = os.environ.get("VIDEO_NO_AI", "") in ("1", "true", "yes")
POLL_S = 3
HEARTBEAT_S = 15
STALE_MIN = 5
WORK_TTL_DAYS = 7
MUSIC_DIR = os.environ.get("MUSIC_DIR", "/app/music")
# Optional dotenv-style file to read ANTHROPIC_API_KEY from (mounted read-only).
SECRETS_ENV_FILE = os.environ.get("SECRETS_ENV_FILE", "")
