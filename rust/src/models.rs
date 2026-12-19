use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub documents: BTreeMap<String, LibraryDocument>,
    pub last_active_doc_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryDocument {
    pub doc_id: String,
    pub filename: String,
    pub title: String,
    pub total_pages: usize,
    pub file_path: String,
    pub current_page: usize,
    pub current_sentence: usize,
    pub progress_percent: f64,
    pub last_opened: f64,
    pub bookmarks: Vec<Bookmark>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Bookmark {
    pub id: String,
    pub page: usize,
    pub sentence_idx: usize,
    pub note: String,
    pub created_at: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    pub tags: BTreeMap<String, Vec<String>>,
    pub rtf: Option<String>,
    pub native_font_scale: f64,
    pub updated_at: f64,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            text: String::new(),
            tags: BTreeMap::new(),
            rtf: None,
            native_font_scale: 1.0,
            updated_at: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeechRule {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub pattern: String,
    pub replacement: String,
    pub match_whole_word: bool,
    pub case_sensitive: bool,
    pub enabled: bool,
}

impl Default for SpeechRule {
    fn default() -> Self {
        Self {
            id: format!("rule-{}", uuid::Uuid::new_v4().simple()),
            label: String::new(),
            kind: "dictionary".into(),
            pattern: String::new(),
            replacement: String::new(),
            match_whole_word: false,
            case_sensitive: false,
            enabled: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WordBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl WordBox {
    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }
}

#[derive(Clone, Debug, Default)]
pub struct PdfFont {
    pub name: String,
    /// Unmodified samples include layout whitespace: tabs must not join stray Latin letters.
    pub sample: String,
    pub arabic_mappings: usize,
    pub latin_mappings: usize,
    pub legacy_arabic: OnceLock<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct ReadingGlyph {
    pub character: char,
    pub font: Arc<PdfFont>,
    pub bounds: WordBox,
}

#[derive(Clone, Debug, Default)]
pub struct ReadingWord {
    pub text: String,
    pub bounds: WordBox,
    pub start: usize,
    /// Original UTF-16 end when a speech-only copy has normalized text.
    pub source_end: Option<usize>,
    pub block: usize,
    pub line: usize,
    /// PDF character provenance; empty for editor text.
    pub glyphs: Vec<ReadingGlyph>,
}

impl ReadingWord {
    pub fn end(&self) -> usize {
        self.source_end
            .unwrap_or_else(|| self.start + self.text.encode_utf16().count())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Sentence {
    pub words: Vec<ReadingWord>,
}

impl Sentence {
    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Debug, Default)]
pub struct PageContent {
    pub index: usize,
    pub width: f64,
    pub height: f64,
    pub sentences: Vec<Sentence>,
}

#[derive(Clone, Debug, Default)]
pub struct TocEntry {
    pub title: String,
    pub page: usize,
    pub level: usize,
    pub sentence_index: usize,
    pub bookmark_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub engine: String,
    pub gender: String,
    pub locale: String,
    pub speaker: i32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WordBoundary {
    pub word: String,
    pub offset_ms: f64,
    pub duration_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioClip {
    pub path: String,
    pub speech_text: String,
    pub word_boundaries: Vec<WordBoundary>,
    pub duration_ms: f64,
    pub playback_rate: f64,
}

impl Default for AudioClip {
    fn default() -> Self {
        Self {
            path: String::new(),
            speech_text: String::new(),
            word_boundaries: Vec::new(),
            duration_ms: 0.0,
            playback_rate: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WordTiming {
    pub start: f64,
    pub end: f64,
}

pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
