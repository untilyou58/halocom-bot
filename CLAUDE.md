# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

Halocom AI (crate name `pancake`): a multi-tenant AI chat assistant for shops. Each shop (tenant) loads knowledge into a notebook; customers chat with it via a public web link, Facebook Messenger, or the API. Answers come from Claude with citations. Built with Rust (axum 0.8), Postgres + pgvector, and Voyage/OpenAI-compatible embeddings. The README, UI text, prompts and customer-facing strings are in Vietnamese. Code comments are in English.

## Commands

This Windows machine has no MSVC linker, so **build and test inside Docker**, not with a local `cargo`:

```bash
# all tests
docker run --rm -v "${PWD}:/app" -v pancake_cargo:/usr/local/cargo/registry \
  -v pancake_target:/target -e CARGO_TARGET_DIR=/target -w /app rust:1-bookworm cargo test
# single test: append a name filter, e.g. `cargo test normalize_phone`
# type-check only: replace `cargo test` with `cargo check`
```

Run the stack (app on `http://localhost:8787`, Postgres on host port 5460). Migrations run automatically at startup:

```bash
cp .env.example .env          # ADMIN_TOKEN, ANTHROPIC_API_KEY, EMBED_API_KEY required
docker compose up -d --build
docker compose --profile tunnel up -d   # optional public trycloudflare.com URL
```

Seed a demo shop and account: `ADMIN_TOKEN=... python scripts/seed_demo.py <username> [password] [demo/shop.json]`. `PACE` (default 21s) spaces out ingestion for rate-limited embedding plans.

Behavioural evals. Run them after changing prompts or the model. They hit a running server and exit 1 on failure: `BASE_URL=http://localhost:8787 ADMIN_TOKEN=... python evals/run.py`. Scenarios live in `evals/scenarios.json`. Matching is plain substring matching (`all`/`any`/`none`) plus `handoff`/`order` flags, so also read the printed answers.

Unit tests are few and only cover pure helpers (`#[cfg(test)]` in `accounts`, `channels`, `ingest`, `orders`). Nothing tests DB-backed code.

## Architecture

- **`main.rs`** builds `AppState` (PgPool, reqwest client, `Config`, in-memory rate-limit/login maps, pending FB logins, the `inbound` debounce map). It merges the routers from `routes`, `channels`, `accounts`, `console`, `train` and `facebook`, then spawns the `followup` background loop. The in-memory state means the app assumes a **single instance**.
- **Auth (`auth.rs`)**: `Tenant` is an axum extractor that accepts `Bearer pk_...` (API key) or `Bearer st_...` (web session). Only hashes are stored. `Admin` accepts an admin user session or the `x-admin-token` header. Every query must filter by `tenant_id`. Handlers check ownership with helpers like `owned_notebook`.
- **SQL**: runtime `sqlx::query`/`query_as` with `.bind()`, never the compile-time `query!` macros, so builds need no database. Schema changes go in a new numbered file in `migrations/`; never edit an applied migration. The embedding dimension is fixed at 1024 (`config::EMBED_DIM` must match `vector(1024)` in `0001_init.sql`).
- **Ingestion (`ingest.rs`)**: source endpoints insert a `processing` row and return 202. `ingest::spawn` extracts text (pdf/docx/html/txt/md/csv), chunks it (1200 chars, 150 overlap), embeds it via `embed.rs` and stores the chunks, then marks the source `ready` or `failed`. It also saves the extracted text in `sources.content`, and replaces a source's old chunks in the same transaction. That is how `PATCH /v1/sources/{id}` (owner edits in the Knowledge view) re-learns a source; an edited file or URL becomes `kind = 'text'`.
- **Chat core (`rag.rs`)**: `chat()` checks the monthly quota and per-conversation rate limits. It loads the last 10 messages, embeds the previous question plus the new message, and pulls the top 8 chunks. If embedding fails, it falls back to the first chunks. It then builds the system prompt (`src/prompts/system.md` + persona section + shop instructions + customer memory) and calls `llm::complete`. The model can call the `create_order` (`orders.rs`) and `create_lead` (`leads.rs`) tools. The reply can contain the control tags `[[SKIP]]` and `[[HANDOFF]]`. `remember()` periodically condenses older messages into `conversations.memory`. `follow_up()` writes the nudges sent by `followup.rs`.
- **LLM (`llm.rs`)**: raw HTTP to the Claude Messages API (there is no Rust SDK). It pins an API version and beta header, and parses citations into `Segment`s. The model and effort come from `LLM_MODEL`/`LLM_EFFORT`.
- **Personas (`persona.rs`)**: `sales`, `care`, `advisor`, `lead`. Each adds a prompt section. Shop instructions take precedence.
- **Messenger (`channels.rs`, `facebook.rs`)**: replies are paced like a person: `mark_seen`, a short reading pause, then typing time per bubble. one platform Facebook App, with one `channels` row per shop Page. The webhook checks the signature, dedupes via `channel_events`, and debounces bursts (`REPLY_WAIT_SECONDS`, using `AppState.inbound`) so several messages get one reply. It splits replies into bubbles of at most 1900 chars. Page echoes that this server did not send mean a staff member replied: `handle_staff_echo` pauses the AI. `facebook.rs` is the OAuth "Connect with Facebook" flow.
- **Handoff / staff takeover**: `conversations.handoff_at` set means the AI stays silent but still stores customer messages (`store_if_paused`). `resume` hands the conversation back. `followup::resume_unanswered` makes the AI answer when staff leave a customer waiting too long.
- **Follow-ups (`followup.rs`)**: a 30s loop that nudges quiet customers. Each nudge waits twice as long as the previous one (`followup_minutes * 2^followups_sent`). They go out only between `FOLLOWUP_FROM_HOUR` and `FOLLOWUP_UNTIL_HOUR` Vietnam time (UTC+7).
- **Web UI**: `web/index.html` (the shop console SPA, served at `/`) and `web/chat.html` (the public chat at `/c/{token}`) are single static files embedded with `include_str!`. Their JSON endpoints live in `console.rs` and `accounts.rs` (login, users, admin shop management). `train.rs` is the "Teach the AI" trainer: a tool-using model that edits knowledge notes and instructions from the owner's plain-language messages. The chat is saved in `train_messages`. A `reset` row marks "Start over": the trainer reads only the turns after the last one, while the owner still sees everything.
- **Errors**: return `AppError` (`error.rs`). The `Forbidden`/`BadRequest`/`Upstream` messages are shown to users (often in Vietnamese). DB and other errors are logged and returned as a generic 500.

## Product constraints that shape the code

- Vietnamese law requires disclosing AI: the first reply in a conversation says so (`FIRST_REPLY_NOTE`, the `disclose_ai` setting). If a customer asks "human or bot?", the AI hands off instead of answering.
- Order prices are read from shop documents by the model, so orders are created as `pending` for staff to confirm.
- Each shop has a monthly AI message quota (`tenants.monthly_message_limit`, `usage_monthly`), and every customer-facing endpoint is rate limited. Keep both in mind when adding endpoints that call the LLM.
