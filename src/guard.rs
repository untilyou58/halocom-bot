//! Guard rails for video scripts, in two layers.
//!
//! 1. Code checks, free and run on every save: phrases the industry pack forbids
//!    or flags, money amounts that appear in no source (campaign, knowledge),
//!    and campaign deadlines that do not match the campaign.
//! 2. A cheap model reads the script for what phrases cannot catch: legal facts
//!    that need checking, people on camera, implied promises, unsafe filming.
//!
//! A script is approved only when no blocking issue is left and the owner has
//! ticked every other one. Issue ids are stable hashes, so a tick survives a
//! re-check as long as the issue itself is unchanged.

use chrono::{Datelike, NaiveDate, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::ai::{self, Ask, Tier};
use crate::content::Item;
use crate::error::AppError;
use crate::library::{self, Pack};
use crate::AppState;

/// Issue levels. `block` and `price` stop approval; the rest need a tick.
pub const BLOCKING: [&str; 2] = ["block", "price"];

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Issue {
    pub id: String,
    /// block, price, date, warn, review, consent, ai
    pub level: String,
    /// Scene number from 1, or none for the hook, CTA, caption.
    pub scene: Option<usize>,
    /// Where: "Hook", "Cảnh 2 - lời thoại", "Caption"...
    pub field: String,
    /// The words that triggered the issue.
    pub quote: String,
    pub reason: String,
    pub suggestion: String,
}

/// One piece of text of a script.
#[derive(Debug)]
pub struct Part {
    pub scene: Option<usize>,
    pub field: String,
    pub text: String,
    /// What the camera shows, rather than words said or written.
    pub visual: bool,
}

/// Every piece of text in a script, labelled for the owner.
pub fn parts(title: &str, script: &Value) -> Vec<Part> {
    let mut out = Vec::new();
    let mut push = |scene: Option<usize>, field: String, text: Option<&str>, visual: bool| {
        if let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) {
            out.push(Part { scene, field, text: text.to_string(), visual });
        }
    };
    push(None, "Tên video".into(), Some(title), false);
    push(None, "Hook".into(), script["hook"].as_str(), false);
    for (i, scene) in script["scenes"].as_array().into_iter().flatten().enumerate() {
        let n = i + 1;
        push(Some(n), format!("Cảnh {n} - lời thoại"), scene["line"].as_str(), false);
        push(Some(n), format!("Cảnh {n} - chữ trên màn hình"), scene["on_screen_text"].as_str(), false);
        push(Some(n), format!("Cảnh {n} - hình ảnh"), scene["visual"].as_str(), true);
        push(Some(n), format!("Cảnh {n} - đạo cụ"), scene["props"].as_str(), true);
    }
    push(None, "CTA".into(), script["cta"].as_str(), false);
    push(None, "Caption".into(), script["caption"].as_str(), false);
    let tags: Vec<&str> = script["hashtags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).collect();
    if !tags.is_empty() {
        push(None, "Hashtag".into(), Some(&tags.join(" ")), false);
    }
    out
}

/// A short stable id (FNV-1a) for an issue.
pub fn issue_id(parts: &[&str]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for part in parts {
        for byte in part.bytes().chain([0u8]) {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

fn issue(level: &str, part: &Part, quote: &str, reason: &str, suggestion: &str) -> Issue {
    Issue {
        id: issue_id(&[level, &part.field, &quote.to_lowercase()]),
        level: level.into(),
        scene: part.scene,
        field: part.field.clone(),
        quote: quote.into(),
        reason: reason.into(),
        suggestion: suggestion.into(),
    }
}

/// Text written without Vietnamese accents: then patterns match without accents too.
fn unaccented(text: &str) -> bool {
    library::fold(text) == text.to_lowercase()
}

/// Whether the phrase occurs in the text, accent-exact, or without accents when
/// the text was typed without them ("bao dau").
pub fn has_phrase(text: &str, pattern: &str) -> bool {
    library::contains_words(text, pattern) || (unaccented(text) && library::contains_words(text, &library::fold(pattern)))
}

/// The words as written in the text ("Hạng A1"), or the pattern when they cannot be cut out.
fn original_case(text: &str, pattern: &str) -> String {
    let lower = text.to_lowercase();
    let wanted = pattern.to_lowercase();
    match lower.find(&wanted) {
        Some(at) if lower.len() == text.len() && text.is_char_boundary(at) && text.is_char_boundary(at + wanted.len()) => text[at..at + wanted.len()].to_string(),
        _ => pattern.to_string(),
    }
}

/// The part of the script that contains a quote, ignoring case, accents and spacing.
fn locate<'a>(parts: &'a [Part], quote: &str) -> Option<&'a Part> {
    let squash = |s: &str| library::fold(s).split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted = squash(quote.trim_matches(|c: char| c == '"' || c == '“' || c == '”' || c.is_whitespace()));
    if wanted.chars().count() < 3 {
        return None;
    }
    parts.iter().find(|p| squash(&p.text).contains(&wanted))
}

/// Pack phrases found in the script.
pub fn phrase_issues(pack: &Pack, parts: &[Part]) -> Vec<Issue> {
    let mut out = Vec::new();
    for part in parts {
        let lists: [(&str, &Vec<library::Phrase>, &str); 4] = [
            ("block", &pack.guards.block, "Bỏ hoặc viết lại câu này."),
            ("warn", &pack.guards.warn, "Chỉ giữ nếu đúng sự thật và có căn cứ; không thì viết lại."),
            ("review", &pack.guards.review, "Đối chiếu với quy định hiện hành trước khi quay."),
            ("consent", &pack.guards.consent, "Chỉ quay và đăng khi người trong hình đồng ý; che thông tin cá nhân."),
        ];
        for (level, phrases, suggestion) in lists {
            // People on camera are found in what the camera shows; claims in what is said.
            if (level == "consent") != part.visual {
                continue;
            }
            for phrase in phrases {
                if has_phrase(&part.text, &phrase.pattern) {
                    let quote = original_case(&part.text, &phrase.pattern);
                    out.push(issue(level, part, &quote, &phrase.reason, suggestion));
                }
            }
        }
    }
    dedupe(out)
}

fn dedupe(issues: Vec<Issue>) -> Vec<Issue> {
    let mut seen = std::collections::HashSet::new();
    issues.into_iter().filter(|i| seen.insert(i.id.clone())).collect()
}

// ---------- money ----------

/// A money amount found in text: its value in đồng and the words it was written as.
#[derive(Debug, PartialEq)]
pub struct Money {
    pub amount: i64,
    pub raw: String,
}

/// Units after a number, folded (no accents). Longest first so "trieu" wins over "tr".
const UNITS: &[(&str, i64)] = &[
    ("nghin dong", 1_000),
    ("ngan dong", 1_000),
    ("trieu dong", 1_000_000),
    ("ty dong", 1_000_000_000),
    ("trieu", 1_000_000),
    ("nghin", 1_000),
    ("ngan", 1_000),
    ("dong", 1),
    ("vnd", 1),
    ("ty", 1_000_000_000),
    ("ti", 1_000_000_000),
    ("cu", 1_000_000),
    ("tr", 1_000_000),
    ("k", 1_000),
    ("d", 1),
];

/// Accented spellings of the money words; the same word typed without accents also counts.
const MONEY_WORDS: &[&str] = &["đồng", "đ", "tỷ", "tỉ", "củ", "nghìn", "ngàn", "triệu", "vnđ"];

/// Whether the original text spells the unit as money ("đồng", not "dòng").
fn unit_written(original: &[char], unit: &str) -> bool {
    let text: String = original.iter().collect::<String>().to_lowercase();
    text.split(' ').zip(unit.split(' ')).all(|(written, plain)| written == plain || (MONEY_WORDS.contains(&written) && library::fold(written) == plain))
}

/// Words after a bare grouped number that show it is not money.
const NOT_MONEY: &[&str] = &[
    "km", "m", "nguoi", "hoc", "cau", "gio", "phut", "luot", "view", "follow", "lan", "xe", "bai", "nam", "thang", "ngay", "%",
];

/// Parses "18.500.000", "1,5", "4.5" into a value with three implied decimals
/// (x1000), so "1,5" is 1500. Vietnamese writes thousands with dots and
/// decimals with commas; three-digit groups always mean thousands.
fn parse_number(token: &str) -> Option<(i64, bool)> {
    let groups: Vec<&str> = token.split(['.', ',']).collect();
    if groups.iter().any(|g| g.is_empty() || !g.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let grouped = groups.len() > 1 && groups[0].len() <= 3 && groups[1..].iter().all(|g| g.len() == 3);
    if groups.len() == 1 || grouped {
        let digits: String = groups.concat();
        return digits.parse::<i64>().ok().map(|v| (v.saturating_mul(1000), grouped));
    }
    if groups.len() == 2 {
        let whole: i64 = groups[0].parse().ok()?;
        let frac = format!("{:0<3}", &groups[1][..groups[1].len().min(3)]);
        let frac: i64 = frac.parse().ok()?;
        return Some((whole * 1000 + frac, false));
    }
    None
}

/// Every money amount in the text: "12.000.000đ", "500k", "1,5 triệu", "18tr5",
/// "18 triệu 500", "2 tỷ", and bare amounts written in thousands groups from
/// 100.000 up ("học phí 18.500.000").
pub fn money(text: &str) -> Vec<Money> {
    let folded = library::fold(text);
    let chars: Vec<char> = folded.chars().collect();
    let original: Vec<char> = text.chars().collect();
    // fold keeps one char per char (it maps, then drops combining marks that
    // only exist in decomposed input), so positions line up for normal text.
    let aligned = chars.len() == original.len();
    let raw = |from: usize, to: usize| -> String {
        if aligned {
            original[from..to].iter().collect::<String>().trim().to_string()
        } else {
            chars[from..to].iter().collect::<String>().trim().to_string()
        }
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i].is_ascii_digit() && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '.' || chars[i - 1] == ','));
        if !starts {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        while end < chars.len() && (chars[end].is_ascii_digit() || ((chars[end] == '.' || chars[end] == ',') && end + 1 < chars.len() && chars[end + 1].is_ascii_digit())) {
            end += 1;
        }
        let token: String = chars[start..end].iter().collect();
        i = end;
        let Some((value, grouped)) = parse_number(&token) else { continue };
        // A unit, possibly after one space.
        let mut j = end;
        if j < chars.len() && chars[j] == ' ' {
            j += 1;
        }
        let rest: String = chars[j..chars.len().min(j + 12)].iter().collect();
        let unit = UNITS.iter().find(|(word, _)| {
            rest.starts_with(word) && {
                let after = rest[word.len()..].chars().next();
                // "18tr5": a digit may follow tr/trieu/ty directly.
                let ends = after.is_none_or(|c| !c.is_alphanumeric()) || (after.is_some_and(|c| c.is_ascii_digit()) && *word != "d" && *word != "k");
                // "2 dòng xe" and "1 tí" fold to money words; the accents tell them apart.
                ends && (!aligned || unit_written(&original[j..(j + word.chars().count()).min(original.len())], word))
            }
        });
        match unit {
            Some((word, factor)) => {
                // "d" only right after the number ("500d", "500đ"), never "5 dong xe" etc.
                if *word == "d" && j != end {
                    continue;
                }
                let mut amount = value.saturating_mul(*factor) / 1000;
                let mut k = j + word.chars().count();
                // "18tr5" = 18.5 triệu; "18 triệu 500" = 18.5 triệu; "18 triệu 500 nghìn" too.
                if *factor >= 1_000_000 {
                    let mut m = k;
                    if m < chars.len() && chars[m] == ' ' {
                        m += 1;
                    }
                    let mut n = m;
                    while n < chars.len() && chars[n].is_ascii_digit() {
                        n += 1;
                    }
                    let digits: String = chars[m..n].iter().collect();
                    let next_alnum = chars.get(n).is_some_and(|c| c.is_alphanumeric());
                    // "18tr5" may have 1-3 digits; after a space only "18 triệu 500" (three digits).
                    let spaced = m > k;
                    if !digits.is_empty() && digits.len() <= 3 && (!spaced || digits.len() == 3) {
                        let tail: String = chars[n..chars.len().min(n + 12)].iter().collect();
                        let tail = tail.trim_start();
                        let small_unit = ["nghin", "ngan", "k"].iter().find(|u| tail.starts_with(*u) && tail[u.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric()));
                        let digit_value: i64 = digits.parse().unwrap_or(0);
                        if let Some(u) = small_unit {
                            amount += digit_value * 1000;
                            n = n + (chars[n..].iter().take_while(|c| **c == ' ').count()) + u.len();
                            k = n;
                        } else if !next_alnum {
                            // "18tr5" -> 500.000; "18 triệu 500" -> 500.000 (hundreds of thousands)
                            let scaled = match digits.len() {
                                1 => digit_value * factor / 10,
                                2 => digit_value * factor / 100,
                                _ => digit_value * factor / 1000,
                            };
                            amount += scaled;
                            k = n;
                        }
                    }
                }
                if amount > 0 {
                    out.push(Money { amount, raw: raw(start, k.min(chars.len())) });
                }
                i = k.max(i);
            }
            None => {
                let whole = value / 1000;
                let next_word: String = rest.split(|c: char| !c.is_alphanumeric() && c != '%').next().unwrap_or("").to_string();
                if grouped && whole >= 100_000 && !NOT_MONEY.contains(&next_word.as_str()) {
                    out.push(Money { amount: whole, raw: raw(start, end) });
                }
            }
        }
    }
    out
}

/// Money amounts in the script that appear in no source.
pub fn price_issues(parts: &[Part], known: &[i64]) -> Vec<Issue> {
    let mut out = Vec::new();
    for part in parts.iter().filter(|p| !p.visual) {
        for m in money(&part.text) {
            if !known.contains(&m.amount) {
                out.push(issue(
                    "price",
                    part,
                    &m.raw,
                    "Số tiền này không có trong chiến dịch đang gắn hay kiến thức của shop.",
                    "Thay bằng [giá], hoặc thêm đúng giá vào chiến dịch hay kho kiến thức rồi kiểm tra lại.",
                ));
            }
        }
    }
    dedupe(out)
}

// ---------- dates ----------

/// Dates written as "25/12", "25/12/2026", "25-12" or "ngày 25 tháng 12".
pub fn dates(text: &str, default_year: i32) -> Vec<(NaiveDate, String)> {
    let folded = library::fold(text);
    let mut out = Vec::new();
    let words: Vec<&str> = folded.split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '(' || c == ')').collect();
    for (i, word) in words.iter().enumerate() {
        let word = word.trim_end_matches(['.', '!', '?', ':']);
        let parts: Vec<&str> = word.split(['/', '-']).collect();
        if (2..=3).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.len() <= 4 && p.chars().all(|c| c.is_ascii_digit())) {
            let day: u32 = parts[0].parse().unwrap_or(0);
            let month: u32 = parts[1].parse().unwrap_or(0);
            let year: i32 = match parts.get(2) {
                Some(y) if y.len() == 4 => y.parse().unwrap_or(default_year),
                Some(y) if y.len() == 2 => 2000 + y.parse::<i32>().unwrap_or(0),
                Some(_) => continue,
                None => default_year,
            };
            if parts[0].len() <= 2 && parts[1].len() <= 2 {
                if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
                    out.push((d, word.to_string()));
                }
            }
        }
        // "ngay 25 thang 12"
        if word == "ngay" && i + 3 < words.len() && words[i + 2] == "thang" {
            let day: u32 = words[i + 1].parse().unwrap_or(0);
            let month: u32 = words[i + 3].trim_end_matches(['.', '!', '?', ':']).parse().unwrap_or(0);
            if let Some(d) = NaiveDate::from_ymd_opt(default_year, month, day) {
                out.push((d, format!("ngày {day} tháng {month}")));
            }
        }
    }
    out
}

/// Dates in the script that fall outside the campaign.
pub fn date_issues(parts: &[Part], starts_on: Option<NaiveDate>, ends_on: Option<NaiveDate>) -> Vec<Issue> {
    let Some(year) = ends_on.or(starts_on).map(|d| d.year()) else { return Vec::new() };
    let mut out = Vec::new();
    for part in parts.iter().filter(|p| !p.visual) {
        for (date, raw) in dates(&part.text, year) {
            let late = ends_on.is_some_and(|end| date > end);
            let early = starts_on.is_some_and(|start| date < start);
            if late || early {
                let range = match (starts_on, ends_on) {
                    (Some(s), Some(e)) => format!("từ {} đến {}", s.format("%d/%m/%Y"), e.format("%d/%m/%Y")),
                    (None, Some(e)) => format!("đến {}", e.format("%d/%m/%Y")),
                    (Some(s), None) => format!("từ {}", s.format("%d/%m/%Y")),
                    _ => String::new(),
                };
                out.push(issue(
                    "date",
                    part,
                    &raw,
                    &format!("Ngày này nằm ngoài thời gian chiến dịch ({range})."),
                    "Sửa cho khớp hạn chiến dịch, hoặc xác nhận nếu ngày này không nói về ưu đãi.",
                ));
            }
        }
    }
    dedupe(out)
}

// ---------- sources ----------

/// Money amounts the shop has written down: campaign prices and texts, the
/// knowledge base and the assistant's instructions.
pub async fn known_amounts(state: &AppState, tenant_id: Uuid, notebook_id: Option<Uuid>, campaign_id: Option<Uuid>) -> Result<Vec<i64>, AppError> {
    let mut texts: Vec<String> = Vec::new();
    let mut amounts: Vec<i64> = Vec::new();
    if let Some(id) = campaign_id {
        let row: Option<(Value, String, String, String, String)> = sqlx::query_as(
            "SELECT prices, offer, gifts, conditions, applies_to FROM content_campaigns WHERE id = $1 AND tenant_id = $2",
        )
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?;
        if let Some((prices, offer, gifts, conditions, applies_to)) = row {
            for p in prices.as_array().into_iter().flatten() {
                if let Some(a) = p["amount"].as_i64() {
                    amounts.push(a);
                }
                texts.push(p["label"].as_str().unwrap_or("").to_string());
            }
            texts.extend([offer, gifts, conditions, applies_to]);
        }
    }
    if let Some(id) = notebook_id {
        let rows: Vec<(Option<String>,)> =
            sqlx::query_as("SELECT content FROM sources WHERE notebook_id = $1 AND tenant_id = $2 AND status = 'ready'")
                .bind(id)
                .bind(tenant_id)
                .fetch_all(&state.db)
                .await?;
        texts.extend(rows.into_iter().filter_map(|(c,)| c));
        let instructions: Option<(String,)> = sqlx::query_as("SELECT instructions FROM notebooks WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(tenant_id)
            .fetch_optional(&state.db)
            .await?;
        texts.extend(instructions.map(|(i,)| i));
    }
    for text in texts {
        amounts.extend(money(&text).into_iter().map(|m| m.amount));
    }
    amounts.sort_unstable();
    amounts.dedup();
    Ok(amounts)
}

/// Every code check on one script.
pub fn code_checks(pack: &Pack, title: &str, script: &Value, known: &[i64], campaign_dates: (Option<NaiveDate>, Option<NaiveDate>)) -> Vec<Issue> {
    let parts = parts(title, script);
    let mut out = phrase_issues(pack, &parts);
    out.extend(price_issues(&parts, known));
    out.extend(date_issues(&parts, campaign_dates.0, campaign_dates.1));
    out
}

// ---------- AI review ----------

const REVIEW_PROMPT: &str = "\
You check the script of a short vertical video for a Vietnamese shop before the owner approves it. \
Code has already caught forbidden phrases and unsourced prices; find what code cannot:

- law: statements about traffic law, fines, licence classes, exam rules, required hours, deadlines \
or any regulation stated as fact. These change often, so a person must verify them.
- consent: a real customer, student, child or bystander is filmed or named, or personal data \
(name, phone, ID, licence number, address) would be shown.
- promise: an implied guarantee of a result (passing, curing, earning), even without the exact \
forbidden words, e.g. \"học ở đây là yên tâm cầm bằng\".
- safety: the scene asks to film while driving in traffic, without a helmet or seat belt, or shows \
a violation as entertainment.
- claim: a superlative or comparison with competitors without evidence, or a fact about the shop \
that is not in the shop knowledge given.
- other: anything else that could embarrass the shop or break Vietnamese advertising rules.

Only report real problems that a careful editor would flag; an empty list is a good answer for a \
clean script. Quote the exact words from the script (in Vietnamese). Write reason and suggestion \
in short, plain Vietnamese for a shop owner. scene is the scene number from 1, or 0 for the hook, \
CTA, caption or title.";

fn review_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["issues"],
        "properties": {
            "issues": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["scene", "kind", "quote", "reason", "suggestion"],
                    "properties": {
                        "scene": { "type": "integer" },
                        "kind": { "type": "string", "enum": ["law", "consent", "promise", "safety", "claim", "other"] },
                        "quote": { "type": "string" },
                        "reason": { "type": "string" },
                        "suggestion": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "law" => "Cần kiểm tra quy định",
        "consent" => "Hình ảnh, thông tin người khác",
        "promise" => "Ngầm hứa kết quả",
        "safety" => "An toàn khi quay",
        "claim" => "Khẳng định chưa có căn cứ",
        _ => "Cần xem lại",
    }
}

/// The model's review. The facts it may rely on are the shop's knowledge.
pub async fn ai_review(state: &AppState, tenant_id: Uuid, pack: &Pack, item: &Item, knowledge: &str) -> Result<Vec<Issue>, AppError> {
    let context = format!(
        "{REVIEW_PROMPT}\n\n## Industry notes\n\n{}\n\n## Shop knowledge (the only facts the script may state)\n\n{}",
        pack.context.join("\n"),
        knowledge.chars().take(12_000).collect::<String>()
    );
    let user = format!(
        "Title: {}\n\nScript (JSON):\n{}",
        item.title,
        serde_json::to_string_pretty(&item.script).unwrap_or_default()
    );
    let ask = Ask { max_tokens: 4000, timeout: 90, ..Ask::new("check", Tier::Fast, vec![ai::cached(context)], user, review_schema()) };
    let value = ai::json(state, Some(tenant_id), ask, |_| Ok(())).await?;
    let scenes = item.script["scenes"].as_array().map(|s| s.len()).unwrap_or(0);
    let all = parts(&item.title, &item.script);
    let mut out = Vec::new();
    for found in value["issues"].as_array().into_iter().flatten().take(12) {
        let kind = found["kind"].as_str().unwrap_or("other");
        let quote = ai::clip(found["quote"].as_str().unwrap_or(""), 300);
        // Where the quote really is; the model's scene number is only a fallback.
        let (scene, field) = match locate(&all, &quote) {
            Some(part) => (part.scene, part.field.clone()),
            None => {
                let scene = found["scene"].as_i64().filter(|n| *n >= 1 && (*n as usize) <= scenes).map(|n| n as usize);
                (scene, scene.map(|n| format!("Cảnh {n}")).unwrap_or_else(|| "Chung".into()))
            }
        };
        out.push(Issue {
            id: issue_id(&["ai", kind, &field, &library::fold(&quote)]),
            level: "ai".into(),
            scene,
            field,
            quote,
            reason: format!("{}: {}", kind_label(kind), ai::clip(found["reason"].as_str().unwrap_or(""), 400)),
            suggestion: ai::clip(found["suggestion"].as_str().unwrap_or(""), 400),
        });
    }
    Ok(dedupe(out))
}

// ---------- stored result ----------

/// Builds the `checks` value of an item: the new issues, the ticks that still
/// apply, and whether the AI layer ran on this exact script.
pub fn record(previous: &Value, issues: Vec<Issue>, ai_ran: bool) -> Value {
    let ids: Vec<&str> = issues.iter().map(|i| i.id.as_str()).collect();
    let acknowledged: Vec<Value> = previous["acknowledged"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["id"].as_str().is_some_and(|id| ids.contains(&id)))
        .cloned()
        .collect();
    let blocking = issues.iter().filter(|i| BLOCKING.contains(&i.level.as_str())).count();
    json!({
        "issues": issues,
        "acknowledged": acknowledged,
        "blocking": blocking,
        "ai_checked": ai_ran,
        "checked_at": Utc::now(),
    })
}

/// Adds ticks from the owner. Blocking issues cannot be ticked.
pub fn acknowledge(checks: &mut Value, ids: &[String], user_id: Uuid, username: &str) {
    let issues = checks["issues"].as_array().cloned().unwrap_or_default();
    let mut acknowledged = checks["acknowledged"].as_array().cloned().unwrap_or_default();
    for id in ids {
        let Some(issue) = issues.iter().find(|i| i["id"] == id.as_str()) else { continue };
        if BLOCKING.contains(&issue["level"].as_str().unwrap_or("")) {
            continue;
        }
        if !acknowledged.iter().any(|a| a["id"] == id.as_str()) {
            acknowledged.push(json!({ "id": id, "by": user_id, "by_name": username, "at": Utc::now() }));
        }
    }
    checks["acknowledged"] = json!(acknowledged);
}

/// Why the script cannot be approved yet, or `Ok`.
pub fn approval_blockers(checks: &Value) -> Result<(), String> {
    let issues = checks["issues"].as_array().cloned().unwrap_or_default();
    let blocking = issues.iter().filter(|i| BLOCKING.contains(&i["level"].as_str().unwrap_or(""))).count();
    if blocking > 0 {
        return Err(format!("Còn {blocking} lỗi phải sửa (câu bị cấm hoặc số tiền không có nguồn)."));
    }
    let acknowledged = checks["acknowledged"].as_array().cloned().unwrap_or_default();
    let open = issues.iter().filter(|i| !acknowledged.iter().any(|a| a["id"] == i["id"])).count();
    if open > 0 {
        return Err(format!("Còn {open} cảnh báo chưa đánh dấu đã kiểm."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amounts(text: &str) -> Vec<i64> {
        money(text).into_iter().map(|m| m.amount).collect()
    }

    #[test]
    fn finds_money_in_many_spellings() {
        assert_eq!(amounts("Học phí 12.000.000đ trọn gói"), [12_000_000]);
        assert_eq!(amounts("chỉ 500k thôi"), [500_000]);
        assert_eq!(amounts("giảm 1,5 triệu"), [1_500_000]);
        assert_eq!(amounts("còn 18tr5 nha"), [18_500_000]);
        assert_eq!(amounts("học phí 18 triệu 500"), [18_500_000]);
        assert_eq!(amounts("18 triệu 500 nghìn"), [18_500_000]);
        assert_eq!(amounts("hạng B 18.500.000"), [18_500_000]);
        assert_eq!(amounts("500 nghìn đồng"), [500_000]);
        assert_eq!(amounts("giá 2 tỷ"), [2_000_000_000]);
        assert_eq!(amounts("12000000 VND"), [12_000_000]);
        assert_eq!(amounts("4.5 triệu"), [4_500_000]);
        assert_eq!(amounts("giá 3 củ"), [3_000_000]);
    }

    #[test]
    fn ignores_numbers_that_are_not_money() {
        assert!(amounts("Học 3 tháng, 600 câu lý thuyết, chạy 810 km").is_empty());
        assert!(amounts("Luật 2024 áp dụng từ 1/1/2025").is_empty());
        assert!(amounts("đi 5km rồi rẽ phải").is_empty());
        assert!(amounts("đọc 5 trang tài liệu").is_empty());
        assert!(amounts("có 2 dòng xe").is_empty());
        assert!(amounts("1.000 học viên").is_empty());
        assert!(amounts("đạt 32/35 câu").is_empty());
        assert!(amounts("chờ thầy 1 tí nhé").is_empty());
        assert!(amounts("0912.345.678").is_empty());
    }

    #[test]
    fn unsourced_prices_are_flagged() {
        let script = json!({ "hook": "Học bằng B chỉ 15 triệu?", "scenes": [{ "line": "Học phí 18.500.000đ đã gồm lệ phí thi", "visual": "Thầy đứng cạnh xe" }], "cta": "Inbox [giá]" });
        let parts = parts("Video học phí", &script);
        let issues = price_issues(&parts, &[18_500_000]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].quote, "15 triệu");
        assert_eq!(issues[0].field, "Hook");
    }

    #[test]
    fn phrases_match_with_and_without_accents() {
        let pack = library::pack("lai-xe");
        let script = json!({
            "hook": "Học ở đây BAO ĐẬU nhé",
            "scenes": [
                { "line": "hoc la dau luon", "visual": "Phỏng vấn học viên vừa thi xong" },
                { "line": "Thiết bị DAT ghi lại quãng đường", "visual": "Màn hình DAT" },
                { "line": "Điểm đạt là bao nhiêu thì thầy sẽ nói", "visual": "Thầy nói" }
            ]
        });
        let issues = phrase_issues(pack, &parts("", &script));
        let levels: Vec<(&str, &str)> = issues.iter().map(|i| (i.level.as_str(), i.quote.as_str())).collect();
        // The quote is the words as written; unaccented text keeps the pattern.
        assert!(levels.contains(&("block", "BAO ĐẬU")), "{levels:?}");
        assert!(levels.contains(&("block", "học là đậu")), "{levels:?}");
        assert!(issues.iter().any(|i| i.level == "consent" && i.scene == Some(1)), "{levels:?}");
        // "Điểm đạt" must not trigger a check meant for the DAT device, and vice versa.
        assert!(!issues.iter().any(|i| i.scene == Some(3) && i.quote == "dat"), "{levels:?}");
    }

    #[test]
    fn dates_outside_the_campaign_are_flagged() {
        let script = json!({ "hook": "Ưu đãi đến hết 31/12", "scenes": [], "cta": "Đăng ký trước ngày 5 tháng 1" });
        let parts = parts("", &script);
        let end = NaiveDate::from_ymd_opt(2026, 12, 31);
        let issues = date_issues(&parts, NaiveDate::from_ymd_opt(2026, 12, 1), end);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].field, "CTA");
    }

    #[test]
    fn approval_needs_fixes_and_ticks() {
        let issue = |id: &str, level: &str| json!({ "id": id, "level": level });
        let mut checks = json!({ "issues": [issue("a", "warn"), issue("b", "review")], "acknowledged": [] });
        assert!(approval_blockers(&checks).is_err());
        acknowledge(&mut checks, &["a".into(), "b".into()], Uuid::nil(), "thay");
        assert!(approval_blockers(&checks).is_ok());
        let mut blocked = json!({ "issues": [issue("c", "price")], "acknowledged": [] });
        acknowledge(&mut blocked, &["c".into()], Uuid::nil(), "thay");
        assert!(approval_blockers(&blocked).is_err());
        // A tick survives a re-check only while the issue is still there.
        let kept = record(&checks, vec![], false);
        assert_eq!(kept["acknowledged"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn ids_are_stable() {
        assert_eq!(issue_id(&["warn", "Hook", "số 1"]), issue_id(&["warn", "Hook", "số 1"]));
        assert_ne!(issue_id(&["warn", "Hook", "số 1"]), issue_id(&["warn", "CTA", "số 1"]));
    }

    #[test]
    fn quotes_are_found_where_they_are() {
        let script = json!({ "hook": "Học A1 hết bao nhiêu?", "scenes": [
            { "line": "Khoản một là học phí." },
            { "line": "Khoản này theo quy định của Bộ Công an,  chưa gồm." }
        ] });
        let all = parts("Học phí A1", &script);
        let part = locate(&all, "“khoản này theo quy định của Bộ Công an”").unwrap();
        assert_eq!(part.scene, Some(2));
        assert_eq!(part.field, "Cảnh 2 - lời thoại");
        assert!(locate(&all, "không có trong kịch bản").is_none());
        assert_eq!(original_case("Học bằng Hạng A1 nhé", "hạng a1"), "Hạng A1");
    }
}
