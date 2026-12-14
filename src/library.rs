//! Industry packs: the styles, content pillars, audience segments, content
//! templates, style questions, guard phrases and readiness thresholds of one
//! industry. They are data (`src/library/*.json`, embedded at build time), so a
//! new industry is a new file. Shops copy what they use into their own profile;
//! the pack itself never changes at run time.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

pub const DEFAULT: &str = "chung";

const SOURCES: &[&str] = &[include_str!("library/lai-xe.json"), include_str!("library/chung.json")];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Pillar {
    pub key: String,
    pub name: String,
    pub description: String,
    pub goal: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Share {
    pub key: String,
    pub share: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Stage {
    pub label: String,
    pub description: String,
    pub per_week: i64,
    pub mix: Vec<Share>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Readiness {
    pub min_followers: i64,
    pub min_posts_per_week: f64,
    pub trust_min_avg_views: f64,
    pub convert_min_avg_views: f64,
    pub convert_min_inbox_per_month: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Structure {
    pub hook_style: String,
    pub pacing: String,
    pub ending: String,
    pub cta: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SampleScene {
    pub shot: String,
    pub line: String,
    pub visual: String,
    pub seconds: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Sample {
    pub title: String,
    pub hook: String,
    pub scenes: Vec<SampleScene>,
    pub cta: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Style {
    pub id: String,
    pub name: String,
    pub short: String,
    pub description: String,
    pub tone: String,
    pub self_pronoun: String,
    pub audience_pronoun: String,
    pub warmth: i64,
    pub humor: i64,
    pub hooks: Vec<String>,
    pub structure: Structure,
    pub filming: String,
    pub editing: String,
    pub avoid: Vec<String>,
    pub pillars: Vec<String>,
    pub sample: Sample,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Segment {
    pub key: String,
    pub name: String,
    pub description: String,
    pub pains: Vec<String>,
    pub needs: Vec<String>,
    pub questions: Vec<String>,
    pub barriers: Vec<String>,
    pub angles: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub pillar: String,
    pub goal: String,
    pub format: String,
    pub difficulty: i64,
    pub duration: [i64; 2],
    pub hook_pattern: String,
    pub angle: String,
    pub storytelling: String,
    pub pacing: String,
    pub cta: String,
    pub engagement: String,
    pub example_hook: String,
    pub outline: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct QuestionOption {
    pub label: String,
    pub scores: HashMap<String, i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub options: Vec<QuestionOption>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Phrase {
    pub pattern: String,
    pub reason: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Guards {
    /// Never allowed: approval is refused while one is present.
    pub block: Vec<Phrase>,
    /// Allowed after the owner confirms it is true.
    pub warn: Vec<Phrase>,
    /// Facts a person must check (law, fines, exam rules).
    pub review: Vec<Phrase>,
    /// Matched against what the camera shows: people or personal data on screen.
    pub consent: Vec<Phrase>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Pack {
    pub id: String,
    pub name: String,
    pub updated: String,
    pub context: Vec<String>,
    pub pillars: Vec<Pillar>,
    pub stages: HashMap<String, Stage>,
    pub readiness: Readiness,
    pub styles: Vec<Style>,
    pub segments: Vec<Segment>,
    pub templates: Vec<Template>,
    pub questions: Vec<Question>,
    pub guards: Guards,
}

impl Pack {
    pub fn style(&self, id: &str) -> Option<&Style> {
        self.styles.iter().find(|s| s.id == id)
    }
    pub fn pillar(&self, key: &str) -> Option<&Pillar> {
        self.pillars.iter().find(|p| p.key == key)
    }
    pub fn template(&self, id: &str) -> Option<&Template> {
        self.templates.iter().find(|t| t.id == id)
    }
    pub fn segment(&self, key: &str) -> Option<&Segment> {
        self.segments.iter().find(|s| s.key == key)
    }
    pub fn stage(&self, key: &str) -> Option<&Stage> {
        self.stages.get(key)
    }
    /// A pillar's display name, or the key itself for a pillar the owner made up.
    pub fn pillar_name(&self, key: &str) -> String {
        self.pillar(key).map(|p| p.name.clone()).unwrap_or_else(|| key.to_string())
    }
}

fn packs() -> &'static Vec<Pack> {
    static PACKS: OnceLock<Vec<Pack>> = OnceLock::new();
    PACKS.get_or_init(|| {
        SOURCES
            .iter()
            .map(|raw| serde_json::from_str::<Pack>(raw).expect("industry pack in src/library is valid"))
            .collect()
    })
}

pub fn all() -> &'static [Pack] {
    packs()
}

/// The pack with this id, or the generic one.
pub fn pack(id: &str) -> &'static Pack {
    let all = packs();
    all.iter().find(|p| p.id == id).or_else(|| all.iter().find(|p| p.id == DEFAULT)).expect("generic pack exists")
}

pub fn exists(id: &str) -> bool {
    packs().iter().any(|p| p.id == id)
}

/// Guesses the industry from what the shop says about itself.
pub fn guess(text: &str) -> &'static str {
    let t = fold(text);
    if ["lai xe", "hoc lai", "sat hach", "gplx", "bang lai", "day lai"].iter().any(|k| t.contains(k)) {
        "lai-xe"
    } else {
        DEFAULT
    }
}

/// Lower case without Vietnamese diacritics ("Đậu" -> "dau"), for matching text
/// written with or without accents.
pub fn fold(text: &str) -> String {
    const GROUPS: &[(&str, char)] = &[
        ("àáạảãâầấậẩẫăằắặẳẵ", 'a'),
        ("èéẹẻẽêềếệểễ", 'e'),
        ("ìíịỉĩ", 'i'),
        ("òóọỏõôồốộổỗơờớợởỡ", 'o'),
        ("ùúụủũưừứựửữ", 'u'),
        ("ỳýỵỷỹ", 'y'),
        ("đ", 'd'),
    ];
    text.to_lowercase()
        .chars()
        .map(|c| {
            GROUPS
                .iter()
                .find(|(set, _)| set.contains(c))
                .map(|(_, plain)| *plain)
                // Combining marks left over from decomposed input.
                .unwrap_or(c)
        })
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect()
}

/// Whether `pattern` occurs in `text` as whole words. Both are lower-cased;
/// a pattern written with accents matches only accented text, so "đạt" never
/// matches "dat" (the DAT device) and the other way round.
pub fn contains_words(text: &str, pattern: &str) -> bool {
    let text = text.to_lowercase();
    let pattern = pattern.to_lowercase();
    if pattern.is_empty() {
        return false;
    }
    let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    let mut from = 0;
    while let Some(pos) = text[from..].find(&pattern) {
        let start = from + pos;
        let end = start + pattern.len();
        if boundary(text[..start].chars().next_back()) && boundary(text[end..].chars().next()) {
            return true;
        }
        from = start + pattern.chars().next().map(char::len_utf8).unwrap_or(1);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_load_and_are_consistent() {
        for pack in all() {
            assert!(!pack.styles.is_empty(), "{} has styles", pack.id);
            for stage in ["foundation", "trust", "convert"] {
                let s = pack.stage(stage).unwrap_or_else(|| panic!("{} has stage {stage}", pack.id));
                assert_eq!(s.mix.iter().map(|m| m.share).sum::<i64>(), 100, "{} {stage} mix adds up", pack.id);
                for m in &s.mix {
                    assert!(pack.pillar(&m.key).is_some(), "{} {stage} uses known pillar {}", pack.id, m.key);
                }
            }
            for style in &pack.styles {
                for p in &style.pillars {
                    assert!(pack.pillar(p).is_some(), "{} style {} uses known pillar {p}", pack.id, style.id);
                }
                assert_eq!(style.hooks.len(), 3, "{} style {} has 3 hooks", pack.id, style.id);
            }
            for t in &pack.templates {
                assert!(pack.pillar(&t.pillar).is_some(), "{} template {} uses known pillar", pack.id, t.id);
                assert!((1..=3).contains(&t.difficulty));
            }
            for q in &pack.questions {
                for o in &q.options {
                    for style in o.scores.keys() {
                        assert!(pack.style(style).is_some(), "{} question {} scores known style {style}", pack.id, q.id);
                    }
                }
            }
            assert_eq!(pack.questions.len(), 5, "{} has 5 questions", pack.id);
        }
        assert_eq!(pack("lai-xe").styles.len(), 8);
        assert_eq!(pack("unknown").id, "chung");
    }

    #[test]
    fn folds_vietnamese() {
        assert_eq!(fold("Đậu 100% Học Lái Xe"), "dau 100% hoc lai xe");
        assert_eq!(guess("Dạy lái xe Hoàng Bằng"), "lai-xe");
        assert_eq!(guess("Shop son môi"), "chung");
    }

    #[test]
    fn matches_whole_words_only() {
        assert!(contains_words("Thiết bị DAT ghi quãng đường", "dat"));
        assert!(!contains_words("Điểm đạt là bao nhiêu", "dat"));
        assert!(!contains_words("cập nhật data mới", "dat"));
        assert!(contains_words("Trung tâm số 1 khu vực", "số 1"));
        assert!(!contains_words("Khoá số 12", "số 1"));
        assert!(contains_words("Chạy 60 km/h", "km/h"));
    }
}
