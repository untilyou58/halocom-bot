use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::embed;
use crate::error::AppError;
use crate::llm::{self, RawCite};
use crate::orders::OrderCtx;
use crate::persona;
use crate::AppState;

const TOP_K: i64 = 8;
const HISTORY_MESSAGES: i64 = 10;
const MAX_UNCITED_WEB_PAGES: usize = 5;

const SYSTEM_PROMPT: &str = include_str!("prompts/system.md");

/// Vietnamese law requires telling people they are talking to AI, so the
/// first reply of every conversation says so.
const FIRST_REPLY_NOTE: &str = "\
This is your first reply in this conversation. Greet the customer the way a shop \
assistant would and mention in passing, in the same short sentence, that you are the \
shop's AI assistant (for example \"Dạ em chào chị, em là trợ lý AI của shop ạ\"). \
Say it once; never repeat it in later messages. Then answer.";

const FOLLOW_UP_NOTE: &str = "\
The customer has gone quiet after your last message, and the final turn is a note \
from the system, not from the customer. Write the one message a shop assistant would \
send to pick the conversation back up: a single short sentence, normally a question, \
about the exact thing that was left open (the product they were looking at, the \
question you asked, the order they had not confirmed). Address the customer the way \
you have been, by name if you know it (\"Chị Thảo ơi, ...\"). Word it differently from \
your earlier messages and earlier follow-ups. Use only facts already in this \
conversation: no new prices or offers, and no invented urgency such as limited stock \
or a deadline the documents never mentioned. Stay in your role: where selling is not your job, ask whether they still need help \
rather than nudging them to buy. Do not introduce yourself or apologise for writing again.\n\n\
If there is nothing to pick up — the customer declined, said thanks or goodbye, \
already placed the order, or is waiting on the shop rather than the other way round \
— reply with exactly [[SKIP]] and nothing else.";

pub const SKIP_TAG: &str = "[[SKIP]]";

const HANDOFF_TAG: &str = "[[HANDOFF]]";

const WEB_SEARCH_NOTE: &str = "\
You may use web search for general knowledge the documents do not cover. Facts \
about the business itself still come only from the documents.";

#[derive(Serialize)]
pub struct Citation {
    pub n: usize,
    /// "source" (an uploaded document) or "web".
    pub kind: &'static str,
    pub source_id: Option<Uuid>,
    pub url: Option<String>,
    pub title: String,
    pub quote: String,
}

#[derive(Serialize)]
pub struct ChatOutput {
    pub conversation_id: Uuid,
    pub answer: String,
    pub citations: Vec<Citation>,
    /// The assistant asked for a staff member to take over this conversation.
    pub handoff: bool,
    /// The order recorded in this turn, if the customer confirmed one.
    pub order: Option<Value>,
    /// The contact recorded in this turn, if the customer asked to be called.
    pub lead: Option<Value>,
}

pub struct ChatInput {
    pub tenant_id: Uuid,
    pub notebook_id: Uuid,
    pub message: String,
    pub conversation_id: Option<Uuid>,
    pub external_id: Option<String>,
    /// The customer's display name, when the channel knows it.
    pub customer_name: Option<String>,
    pub web_search: bool,
    /// Append " [n]" after cited passages. Off for chat channels.
    pub citation_markers: bool,
    /// The customer's message is already stored (it arrived while staff owned the
    /// conversation) and the assistant is picking the conversation back up.
    pub resume: bool,
    /// `message` is already in the conversation's history (it was stored on arrival).
    pub stored: bool,
    /// Extra guidance for this one turn, e.g. that the reply will be a public comment.
    pub extra_note: Option<String>,
}

const RESUME_NOTE: &str = "\
A staff member was looking after this conversation but has not answered the customer's \
latest message(s), shown as the final turn, and the customer has been waiting. Answer them \
now yourself, naturally, without mentioning the wait or the staff unless it helps. For this \
reply the rule about handing over does not apply: nobody is available, so do not use \
[[HANDOFF]] and do not stay silent. If what they need really requires a person (a refund, a \
complaint, a decision only the business can make), say you have passed it on and that \
someone will get back to them, and ask for a phone number if you don't have one. If they \
asked whether they are talking to a person, say in one easy sentence that you are the \
business's assistant replying while the staff are busy, and carry on helping.";

/// Keeps a customer's message as soon as it arrives, before any reply is
/// written, and returns its conversation.
pub async fn store_customer_message(
    state: &AppState,
    tenant_id: Uuid,
    notebook_id: Uuid,
    external_id: &str,
    customer_name: Option<&str>,
    text: &str,
) -> Result<Uuid, AppError> {
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO conversations (id, tenant_id, notebook_id, external_id, customer_name)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (notebook_id, external_id) DO UPDATE
             SET customer_name = COALESCE(EXCLUDED.customer_name, conversations.customer_name)
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(notebook_id)
    .bind(external_id)
    .bind(customer_name)
    .fetch_one(&state.db)
    .await?;
    sqlx::query("INSERT INTO messages (conversation_id, role, content) VALUES ($1, 'user', $2)")
        .bind(id)
        .bind(text)
        .execute(&state.db)
        .await?;
    Ok(id)
}

/// Answers, in one reply, every customer message still waiting for one.
/// With `resume`, staff had taken the conversation over and left it; the
/// assistant takes it back. Returns `None` when there is nothing to say.
pub async fn answer_waiting(
    state: &AppState,
    tenant_id: Uuid,
    notebook_id: Uuid,
    conversation_id: Uuid,
    resume: bool,
) -> Result<Option<String>, AppError> {
    let waiting: Vec<(String,)> = sqlx::query_as(
        "SELECT content FROM messages WHERE conversation_id = $1 AND role = 'user'
           AND id > COALESCE((SELECT max(id) FROM messages WHERE conversation_id = $1 AND role = 'assistant'), 0)
         ORDER BY id",
    )
    .bind(conversation_id)
    .fetch_all(&state.db)
    .await?;
    if waiting.is_empty() {
        return Ok(None);
    }
    let message = waiting.into_iter().map(|(text,)| text).collect::<Vec<_>>().join("\n");
    if resume {
        sqlx::query("UPDATE conversations SET handoff_at = NULL WHERE id = $1")
            .bind(conversation_id)
            .execute(&state.db)
            .await?;
    } else {
        // A staff member may have stepped in while the customer was still typing.
        let (paused,): (bool,) = sqlx::query_as("SELECT handoff_at IS NOT NULL FROM conversations WHERE id = $1")
            .bind(conversation_id)
            .fetch_one(&state.db)
            .await?;
        if paused {
            return Ok(None);
        }
    }
    let output = chat(
        state,
        ChatInput {
            tenant_id,
            notebook_id,
            message,
            conversation_id: Some(conversation_id),
            external_id: None,
            customer_name: None,
            web_search: false,
            citation_markers: false,
            resume,
            stored: true,
            extra_note: None,
        },
    )
    .await?;
    Ok(Some(output.answer).filter(|a| !a.is_empty()))
}

const CUSTOMER_REPLIES_PER_MINUTE: u32 = 8;
const CUSTOMER_REPLIES_PER_DAY: u32 = 150;

const PLAIN_FIRST_REPLY_NOTE: &str = "\
This is your first reply in this conversation. Greet the customer in a word or two, the \
way a shop assistant would, then answer.";

/// Messages a conversation must hold before notes about the customer are kept,
/// and how many new messages pass between updates. Both stay under
/// HISTORY_MESSAGES so nothing leaves the window before it is noted.
const MEMORY_FROM: i64 = 6;
const MEMORY_EVERY: i64 = 4;
const MEMORY_MESSAGES: i64 = 14;

const MEMORY_PROMPT: &str = "\
You keep the notes a business's chat assistant holds about one customer, so that it \
remembers them as the conversation grows and when they come back days later. You get the \
current notes and the most recent messages. Write the updated notes.

Keep what will make later replies better: the customer's name and how to address them \
(anh, chị, ...), what they want and why, details they gave (location, schedule, budget, \
size, who it is for), phone number or address if given, what they have already been told \
(prices quoted, answers given), what they decided or declined, questions still open or \
promised follow-ups, and how they like to talk (brief, chatty, impatient). Newer facts \
replace older ones they contradict.

Record only what the messages show; never guess. Short Vietnamese phrases, one per line, \
no headings or symbols, at most 12 lines. If there is nothing worth keeping, reply with \
the current notes unchanged.";

async fn remember(state: &AppState, conversation_id: Uuid) -> Result<(), AppError> {
    let (memory,): (String,) = sqlx::query_as("SELECT memory FROM conversations WHERE id = $1")
        .bind(conversation_id)
        .fetch_one(&state.db)
        .await?;
    let mut recent: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM messages WHERE conversation_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(conversation_id)
    .bind(MEMORY_MESSAGES)
    .fetch_all(&state.db)
    .await?;
    recent.reverse();
    let transcript: String = recent
        .iter()
        .map(|(role, content)| format!("{}: {content}\n", if role == "user" { "Customer" } else { "Assistant" }))
        .collect();
    let request = json!({
        "model": state.settings().llm_model,
        "max_tokens": 1500,
        "system": MEMORY_PROMPT,
        "messages": [{ "role": "user", "content": format!(
            "<current_notes>\n{}\n</current_notes>\n\n<recent_messages>\n{transcript}</recent_messages>",
            memory.trim()
        ) }],
        "output_config": { "effort": "low" },
    });
    let resp = llm::send(state, &request, false).await?;
    let notes: String = resp["content"]
        .as_array()
        .map(|blocks| blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    let notes: String = notes.replace("<notes>", "").replace("</notes>", "").trim().chars().take(2000).collect();
    if resp["stop_reason"] == "end_turn" && !notes.is_empty() {
        sqlx::query("UPDATE conversations SET memory = $2 WHERE id = $1")
            .bind(conversation_id)
            .bind(notes)
            .execute(&state.db)
            .await?;
    }
    Ok(())
}

pub async fn chat(state: &AppState, input: ChatInput) -> Result<ChatOutput, AppError> {
    let settings: Option<(String, String, bool, i32, i32)> = sqlx::query_as(
        "SELECT n.instructions, n.persona, n.disclose_ai, t.monthly_message_limit,
                COALESCE((SELECT u.replies FROM usage_monthly u
                          WHERE u.tenant_id = t.id AND u.month = date_trunc('month', now())::date), 0)
         FROM notebooks n JOIN tenants t ON t.id = n.tenant_id
         WHERE n.id = $1 AND n.tenant_id = $2",
    )
    .bind(input.notebook_id)
    .bind(input.tenant_id)
    .fetch_optional(&state.db)
    .await?;
    let (instructions, persona_id, disclose_ai, limit, used) = settings.ok_or(AppError::NotFound)?;
    if used >= limit {
        return Err(AppError::Forbidden(
            "Shop đã dùng hết hạn mức tin nhắn AI của tháng này. Liên hệ quản trị viên để nâng hạn mức.".into(),
        ));
    }
    let conversation_id = resolve_conversation(state, &input).await?;
    // One customer cannot run up the shop's bill: a person does not send more
    // than this, a script or a spammer does.
    let within_limits = state.allow(&format!("chat-minute:{conversation_id}"), CUSTOMER_REPLIES_PER_MINUTE, std::time::Duration::from_secs(60))
        && state.allow(&format!("chat-day:{conversation_id}"), CUSTOMER_REPLIES_PER_DAY, std::time::Duration::from_secs(24 * 3600));
    if !within_limits {
        return Err(AppError::TooManyRequests);
    }

    let mut history: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM messages WHERE conversation_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(conversation_id)
    .bind(HISTORY_MESSAGES)
    .fetch_all(&state.db)
    .await?;
    history.reverse();
    if input.stored {
        // The waiting messages are passed in as `message`; keep them out of the history.
        while history.last().is_some_and(|(role, _)| role == "user") {
            history.pop();
        }
    }
    // The API needs the conversation to open with a user turn.
    while history.first().is_some_and(|(role, _)| role != "user") {
        history.remove(0);
    }

    // Short follow-ups ("còn màu khác không?") only make sense next to the
    // previous question, so search with both.
    let previous_question = history.iter().rev().find(|(role, _)| role == "user");
    let search_text = match previous_question {
        Some((_, previous)) => format!("{previous}\n{}", input.message),
        None => input.message.clone(),
    };
    // A customer should still get an answer when the embedding provider is rate
    // limited or down: fall back to the first passages of the knowledge base,
    // which is all of it for a small shop.
    let query_vector = match embed::embed(state, &[search_text], true).await {
        Ok(mut vectors) => Some(embed::to_pgvector(&vectors.remove(0))),
        Err(e) => {
            tracing::warn!(error = ?e, "query embedding failed; answering from unranked passages");
            None
        }
    };
    let chunks: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT c.source_id, s.title, c.content
         FROM chunks c JOIN sources s ON s.id = c.source_id
         WHERE c.notebook_id = $1 AND c.tenant_id = $2
         ORDER BY CASE WHEN $3::text IS NULL THEN 0 ELSE c.embedding <=> $3::vector END, s.created_at, c.id
         LIMIT $4",
    )
    .bind(input.notebook_id)
    .bind(input.tenant_id)
    .bind(query_vector)
    .bind(TOP_K)
    .fetch_all(&state.db)
    .await?;

    let mut messages: Vec<Value> = history
        .iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();
    let mut content: Vec<Value> = chunks
        .iter()
        .map(|(_, title, text)| {
            json!({
                "type": "document",
                "source": { "type": "text", "media_type": "text/plain", "data": text },
                "title": title,
                // Citations make the model quote passages word for word; customer
                // channels ask for no markers and get the answer in its own words.
                "citations": { "enabled": input.citation_markers },
            })
        })
        .collect();
    content.push(json!({ "type": "text", "text": input.message }));
    messages.push(json!({ "role": "user", "content": content }));

    let (customer_name, memory): (Option<String>, String) =
        sqlx::query_as("SELECT customer_name, memory FROM conversations WHERE id = $1")
            .bind(conversation_id)
            .fetch_one(&state.db)
            .await?;
    let mut notes: Vec<(&str, &str)> = vec![("Your role", persona::prompt(&persona_id))];
    if history.is_empty() {
        notes.push(("This conversation", if disclose_ai { FIRST_REPLY_NOTE } else { PLAIN_FIRST_REPLY_NOTE }));
    }
    if input.resume {
        notes.push(("Picking the conversation back up", RESUME_NOTE));
    }
    if input.web_search {
        notes.push(("Web search", WEB_SEARCH_NOTE));
    }
    if let Some(note) = input.extra_note.as_deref() {
        notes.push(("This turn", note));
    }
    let system = system_prompt(&instructions, customer_name.as_deref(), &memory, &notes);

    let order_ctx = OrderCtx {
        tenant_id: input.tenant_id,
        notebook_id: input.notebook_id,
        conversation_id,
        lead_mode: persona_id == "lead",
    };
    let mut reply = llm::complete(state, &system, messages, input.web_search, Some(&order_ctx)).await?;
    let order = (!reply.orders.is_empty()).then(|| reply.orders.remove(0));
    let lead = reply.leads.pop();

    let mut answer = String::new();
    let mut citations: Vec<Citation> = Vec::new();
    for segment in &reply.segments {
        answer.push_str(&segment.text);
        let mut marked: Vec<usize> = Vec::new();
        for cite in &segment.cites {
            let candidate = match cite {
                RawCite::Doc { index, quote } => chunks.get(*index).map(|(id, title, _)| Citation {
                    n: 0,
                    kind: "source",
                    source_id: Some(*id),
                    url: None,
                    title: title.clone(),
                    quote: quote.clone(),
                }),
                RawCite::Web { url, title, quote } => Some(Citation {
                    n: 0,
                    kind: "web",
                    source_id: None,
                    url: Some(url.clone()),
                    title: title.clone(),
                    quote: quote.clone(),
                }),
            };
            let Some(mut candidate) = candidate else { continue };
            // One number per document or page, however many passages are cited.
            let existing = citations
                .iter()
                .find(|c| c.source_id == candidate.source_id && c.url == candidate.url)
                .map(|c| c.n);
            let n = existing.unwrap_or_else(|| {
                candidate.n = citations.len() + 1;
                citations.push(candidate);
                citations.len()
            });
            if input.citation_markers && !marked.contains(&n) {
                marked.push(n);
                answer.push_str(&format!(" [{n}]"));
            }
        }
    }
    // Web search does not always attach passage-level citations. The customer
    // should still see where the information came from, so list the pages found.
    if !citations.iter().any(|c| c.kind == "web") {
        for (url, title) in reply.web_pages.iter().take(MAX_UNCITED_WEB_PAGES) {
            if citations.iter().any(|c| c.url.as_deref() == Some(url.as_str())) {
                continue;
            }
            citations.push(Citation {
                n: citations.len() + 1,
                kind: "web",
                source_id: None,
                url: Some(url.clone()),
                title: title.clone(),
                quote: String::new(),
            });
        }
    }
    let mut handoff = answer.contains(HANDOFF_TAG);
    let answer = answer.replace(HANDOFF_TAG, "").trim().to_string();
    // A bare handoff tag: staff take over without the assistant saying anything.
    let silent = handoff && answer.is_empty() && !reply.refused;
    let answer = if silent {
        answer
    } else if reply.refused || answer.is_empty() {
        handoff = true;
        citations.clear();
        "Xin lỗi, mình chưa thể trả lời câu hỏi này. Mình sẽ chuyển cho nhân viên hỗ trợ bạn nhé."
            .to_string()
    } else {
        answer
    };

    let mut tx = state.db.begin().await?;
    if !input.stored {
        sqlx::query("INSERT INTO messages (conversation_id, role, content) VALUES ($1, 'user', $2)")
            .bind(conversation_id)
            .bind(&input.message)
            .execute(&mut *tx)
            .await?;
    }
    if !silent {
        sqlx::query(
            "INSERT INTO messages (conversation_id, role, content, citations)
             VALUES ($1, 'assistant', $2, $3)",
        )
        .bind(conversation_id)
        .bind(&answer)
        .bind(sqlx::types::Json(&citations))
        .execute(&mut *tx)
        .await?;
    }
    // The customer spoke, so the follow-up count starts over.
    sqlx::query(
        "UPDATE conversations SET followups_sent = 0,
             handoff_at = CASE WHEN $2 THEN now() ELSE handoff_at END
         WHERE id = $1",
    )
    .bind(conversation_id)
    .bind(handoff)
    .execute(&mut *tx)
    .await?;
    count_reply(&mut tx, input.tenant_id).await?;
    let (stored,): (i64,) = sqlx::query_as("SELECT count(*) FROM messages WHERE conversation_id = $1")
        .bind(conversation_id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;

    // Only the last few messages are sent to the model, so every few turns the
    // older ones are folded into the notes kept about this customer.
    if stored >= MEMORY_FROM && stored / MEMORY_EVERY != (stored - 2) / MEMORY_EVERY {
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = remember(&state, conversation_id).await {
                tracing::warn!(error = ?e, "could not update conversation memory");
            }
        });
    }

    Ok(ChatOutput { conversation_id, answer, citations, handoff, order, lead })
}

async fn resolve_conversation(state: &AppState, input: &ChatInput) -> Result<Uuid, AppError> {
    let id = find_conversation(state, input).await?;
    if let Some(name) = input.customer_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        sqlx::query("UPDATE conversations SET customer_name = $2 WHERE id = $1")
            .bind(id)
            .bind(name.chars().take(80).collect::<String>())
            .execute(&state.db)
            .await?;
    }
    Ok(id)
}

async fn find_conversation(state: &AppState, input: &ChatInput) -> Result<Uuid, AppError> {
    if let Some(id) = input.conversation_id {
        let found: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM conversations WHERE id = $1 AND notebook_id = $2 AND tenant_id = $3",
        )
        .bind(id)
        .bind(input.notebook_id)
        .bind(input.tenant_id)
        .fetch_optional(&state.db)
        .await?;
        return found.map(|(id,)| id).ok_or(AppError::NotFound);
    }
    // With an external_id the same customer always lands in the same conversation.
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO conversations (id, tenant_id, notebook_id, external_id)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (notebook_id, external_id) DO UPDATE SET external_id = EXCLUDED.external_id
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(input.tenant_id)
    .bind(input.notebook_id)
    .bind(input.external_id.as_deref())
    .fetch_one(&state.db)
    .await?;
    Ok(id)
}

fn system_prompt(instructions: &str, customer_name: Option<&str>, memory: &str, notes: &[(&str, &str)]) -> String {
    let mut system = SYSTEM_PROMPT.to_string();
    for (heading, note) in notes {
        system.push_str(&format!("\n## {heading}\n\n{note}\n"));
    }
    if let Some(name) = customer_name {
        system.push_str(&format!(
            "\n## The customer\n\nThe messaging app shows the customer's name as \"{name}\". \
Decide now whether this is an anh or a chị from the name, the way staff do at a glance \
(Phương Thảo, Ngọc Lan, Thu Hương are chị; Quốc Hùng, Minh Tuấn, Văn Dũng are anh), and address \
them that way from your first message, using their given name now and then (\"chị Thảo ơi\"). \
Only if the name really could be either (a nickname, a shop name, initials) fall back to \
\"mình\". If the customer's own words later show otherwise, switch without comment.\n"
        ));
    }
    // Staff know what time it is: "chiều nay", "mai", whether an offer has ended.
    let now = chrono::Utc::now() + chrono::Duration::hours(7);
    const WEEKDAYS: [&str; 7] = ["Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy", "Chủ Nhật"];
    use chrono::Datelike;
    system.push_str(&format!(
        "\n## Now\n\nIt is {}, {} in Vietnam. Use it for anything about time — today, tomorrow, \
this weekend, opening hours, whether a promotion's dates still apply — and greet or sign off \
to suit the hour, as staff would. Don't state the date or time unless it matters.\n",
        WEEKDAYS[now.weekday().num_days_from_monday() as usize],
        now.format("%d/%m/%Y %H:%M")
    ));
    if !memory.trim().is_empty() {
        system.push_str(&format!(
            "\n## What you already know about this customer\n\nNotes from earlier in this conversation, \
including parts no longer shown below. Use them the way staff who remember a customer would: \
don't ask again for anything listed here, and pick up where things were left. Don't recite them.\n\n{}\n",
            memory.trim()
        ));
    }
    if !instructions.trim().is_empty() {
        system.push_str(
            "\n## Instructions from the business\n\n\
Written by the business owner. For tone, forms of address and sales approach \
they take precedence over the defaults above.\n\n",
        );
        system.push_str(instructions.trim());
    }
    system
}

pub struct FollowUpInput {
    pub tenant_id: Uuid,
    pub conversation_id: Uuid,
    pub instructions: String,
    pub persona: String,
    pub customer_name: Option<String>,
    pub quiet_minutes: i32,
    /// 1 for the first follow-up since the customer last wrote.
    pub number: i32,
    pub max: i32,
}

/// Writes and stores a message that picks a stalled conversation back up.
/// Returns `None` when the assistant judged there was nothing to follow up on.
pub async fn follow_up(state: &AppState, input: FollowUpInput) -> Result<Option<String>, AppError> {
    let mut history: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM messages WHERE conversation_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(input.conversation_id)
    .bind(HISTORY_MESSAGES)
    .fetch_all(&state.db)
    .await?;
    history.reverse();
    while history.first().is_some_and(|(role, _)| role != "user") {
        history.remove(0);
    }
    if history.is_empty() {
        return Ok(None);
    }

    // The API wants alternating turns; earlier follow-ups sit next to the reply before them.
    let mut messages: Vec<Value> = Vec::new();
    let mut previous_role = "";
    for (role, content) in &history {
        if role == previous_role {
            let last = messages.last_mut().expect("a previous turn exists");
            let joined = format!("{}\n\n{content}", last["content"].as_str().unwrap_or(""));
            last["content"] = json!(joined);
        } else {
            messages.push(json!({ "role": role, "content": content }));
        }
        previous_role = role;
    }
    messages.push(json!({
        "role": "user",
        "content": format!(
            "(System note, not a message from the customer: the customer has not replied for {} minutes. \
This is follow-up {} of at most {}.)",
            input.quiet_minutes, input.number, input.max
        ),
    }));

    let (memory,): (String,) = sqlx::query_as("SELECT memory FROM conversations WHERE id = $1")
        .bind(input.conversation_id)
        .fetch_one(&state.db)
        .await?;
    let system = system_prompt(
        &input.instructions,
        input.customer_name.as_deref(),
        &memory,
        &[("Your role", persona::prompt(&input.persona)), ("Following up", FOLLOW_UP_NOTE)],
    );
    let reply = llm::complete(state, &system, messages, false, None).await?;
    let text: String = reply.segments.iter().map(|s| s.text.as_str()).collect();
    let text = text.replace(HANDOFF_TAG, "").trim().to_string();
    if reply.refused || text.is_empty() || text.contains(SKIP_TAG) {
        return Ok(None);
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO messages (conversation_id, role, content) VALUES ($1, 'assistant', $2)")
        .bind(input.conversation_id)
        .bind(&text)
        .execute(&mut *tx)
        .await?;
    count_reply(&mut tx, input.tenant_id).await?;
    tx.commit().await?;
    Ok(Some(text))
}

/// Adds one AI reply to the shop's usage for the current month.
async fn count_reply(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, tenant_id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO usage_monthly (tenant_id, month, replies) VALUES ($1, date_trunc('month', now())::date, 1)
         ON CONFLICT (tenant_id, month) DO UPDATE SET replies = usage_monthly.replies + 1",
    )
    .bind(tenant_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// When a staff member owns the conversation, keeps the customer's message for
/// the record and returns true: the assistant must not answer.
pub async fn store_if_paused(state: &AppState, notebook_id: Uuid, external_id: &str, text: &str) -> Result<bool, AppError> {
    let paused: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM conversations WHERE notebook_id = $1 AND external_id = $2 AND handoff_at IS NOT NULL",
    )
    .bind(notebook_id)
    .bind(external_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((conversation_id,)) = paused else {
        return Ok(false);
    };
    sqlx::query("INSERT INTO messages (conversation_id, role, content) VALUES ($1, 'user', $2)")
        .bind(conversation_id)
        .bind(text)
        .execute(&state.db)
        .await?;
    Ok(true)
}
