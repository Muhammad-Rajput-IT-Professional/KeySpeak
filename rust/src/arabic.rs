//! Speech-only preparation. PDF text, source offsets, and highlight rectangles are immutable.
use crate::models::{PdfFont, ReadingWord, Sentence, Voice};
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

static UNDEFINED: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[\p{Cn}\p{Co}\p{Cf}]").unwrap());

pub struct PreparedSpeech {
    pub text: String,
    pub words: Vec<ReadingWord>,
    pub source_indices: Vec<usize>,
}

pub(crate) fn is_arabic(c: char) -> bool {
    matches!(c as u32, 0x0600..=0x06ff | 0x0750..=0x077f | 0x0870..=0x089f |
        0x08a0..=0x08ff | 0xfb50..=0xfdff | 0xfe70..=0xfeff | 0x10e60..=0x10e7f |
        0x10ec0..=0x10eff | 0x1ee00..=0x1eeff)
}

pub(crate) fn is_latin(c: char) -> bool {
    c.is_alphabetic()
        && matches!(c as u32, 0x0041..=0x024f | 0x1d00..=0x1d7f |
        0x1e00..=0x1eff | 0x2c60..=0x2c7f | 0xa720..=0xa7ff | 0xab30..=0xab6f |
        0xfb00..=0xfb06)
}

fn layout(c: char) -> bool {
    matches!(c, '\t' | '\r' | '\n' | ' ')
}

fn unusable(c: char) -> bool {
    c.is_control() && !layout(c)
        || matches!(c as u32, 0x007f..=0x009f | 0x00ad | 0x061c | 0x200b..=0x200f |
            0x202a..=0x202e | 0x2060..=0x206f | 0xd800..=0xdfff | 0xe000..=0xf8ff |
            0xf0000..=0xffffd | 0x100000..=0x10fffd | 0xfff9..=0xffff)
        || (c as u32 & 0xffff >= 0xfffe)
        || UNDEFINED.is_match(c.encode_utf8(&mut [0; 4]))
}

fn latin_word(sample: &str) -> bool {
    sample
        .split(|c: char| !is_latin(c))
        .any(|s| s.chars().count() >= 2)
}

fn legacy(font: &PdfFont) -> bool {
    *font.legacy_arabic.get_or_init(|| {
        let arabic = font.sample.chars().filter(|c| is_arabic(*c)).count();
        let latin = font.sample.chars().filter(|c| is_latin(*c)).count();
        let controls = font
            .sample
            .chars()
            .filter(|c| c.is_control() && !layout(*c))
            .count();
        let dictionary = font.arabic_mappings >= 2
            && font.arabic_mappings > font.latin_mappings.saturating_mul(2);
        let corrupt = controls >= 3 && controls > latin;
        (dictionary || arabic > 0) && (corrupt || !latin_word(&font.sample))
    })
}

fn excluded(c: char, font: &PdfFont) -> bool {
    is_arabic(c) || unusable(c) || legacy(font)
}

fn recovered(word: &ReadingWord) -> Option<String> {
    if word.glyphs.is_empty() {
        return None;
    }
    let returned: Vec<char> = word.text.nfkc().collect();
    let mut selected = vec![false; returned.len()];
    let mut discarded = std::collections::HashMap::<char, usize>::new();
    let mut retained = Vec::new();
    for glyph in &word.glyphs {
        for c in glyph.character.to_string().nfkc() {
            if excluded(glyph.character, &glyph.font) {
                *discarded.entry(c).or_default() += 1;
            } else {
                retained.push(c);
            }
        }
    }
    let mirror = |c| match c {
        ')' => '(',
        ']' => '[',
        '}' => '{',
        _ => c,
    };
    let mut cursor = 0;
    for &c in retained.iter().filter(|c| c.is_alphanumeric()) {
        if c.is_whitespace() {
            continue;
        }
        let position = returned
            .iter()
            .enumerate()
            .skip(cursor)
            .find_map(|(i, actual)| (mirror(*actual) == mirror(c)).then_some(i))?;
        selected[position] = true;
        cursor = position + 1;
    }
    for c in retained
        .into_iter()
        .filter(|c| !c.is_alphanumeric() && !c.is_whitespace())
    {
        let position = returned
            .iter()
            .enumerate()
            .find_map(|(i, actual)| (!selected[i] && mirror(*actual) == mirror(c)).then_some(i));
        if let Some(position) = position {
            selected[position] = true;
        }
    }
    for (i, c) in returned.iter().enumerate() {
        if !selected[i] && !c.is_whitespace() && !is_arabic(*c) && !unusable(*c) {
            let count = discarded.get_mut(c)?;
            *count = count.checked_sub(1)?;
        }
    }
    let mut output = String::new();
    let mut previous = None;
    for (index, c) in returned.into_iter().enumerate() {
        if !selected[index] {
            continue;
        }
        if previous.is_some_and(|p| index > p + 1)
            && c.is_alphanumeric()
            && output
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
        {
            output.push(' ');
        }
        output.push(c);
        previous = Some(index);
    }
    Some(output)
}

fn fold(c: char, output: &mut String) {
    if is_combining_mark(c) && output.chars().next_back().is_some_and(is_latin) {
        return;
    }
    if !is_latin(c) {
        output.push(c);
        return;
    }
    let special = match c {
        'æ' => Some("ae"),
        'Æ' => Some("AE"),
        'œ' => Some("oe"),
        'Œ' => Some("OE"),
        'ø' => Some("o"),
        'Ø' => Some("O"),
        'ł' => Some("l"),
        'Ł' => Some("L"),
        'đ' | 'ð' => Some("d"),
        'Đ' | 'Ð' => Some("D"),
        'þ' => Some("th"),
        'Þ' => Some("Th"),
        'ß' => Some("ss"),
        'ẞ' => Some("SS"),
        'ı' => Some("i"),
        'ħ' => Some("h"),
        'Ħ' => Some("H"),
        _ => None,
    };
    if let Some(value) = special {
        output.push_str(value);
    } else {
        output.extend(c.to_string().nfkd().filter(|c| !is_combining_mark(*c)));
    }
}

/// Only an explicit English locale authorizes Arabic suppression.
/// `words` and `source_indices` are parallel. Word text is normalized for timing
/// alignment, while source spans, glyph provenance, and geometry remain original.
pub fn prepare(sentence: &Sentence, voice: &Voice) -> PreparedSpeech {
    let english = voice
        .locale
        .split(['-', '_'])
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("en"));
    if !english {
        return PreparedSpeech {
            text: sentence.text(),
            words: sentence.words.clone(),
            source_indices: (0..sentence.words.len()).collect(),
        };
    }
    let mut result = PreparedSpeech {
        text: String::new(),
        words: vec![],
        source_indices: vec![],
    };
    let mut previous: Option<(usize, String)> = None;
    for (index, word) in sentence.words.iter().enumerate() {
        let mut spoken = String::new();
        if word.glyphs.iter().map(|g| g.character).collect::<String>() == word.text {
            // Per-character PDFium extraction keeps font correspondence even for RTL/reordered
            // text, mirrored parentheses, and punctuation in separate text objects.
            let mut gap = false;
            for glyph in &word.glyphs {
                let c = glyph.character;
                if excluded(c, &glyph.font) {
                    gap |= is_arabic(c) || legacy(&glyph.font);
                    continue;
                }
                if gap
                    && c.is_alphanumeric()
                    && spoken
                        .chars()
                        .next_back()
                        .is_some_and(char::is_alphanumeric)
                {
                    spoken.push(' ');
                }
                gap = false;
                fold(c, &mut spoken);
            }
        } else if let Some(retained) = recovered(word) {
            for c in retained.chars() {
                fold(c, &mut spoken);
            }
        } else {
            // Never use positional guesses for mixed text without complete provenance.
            let mut gap = false;
            for c in word.text.chars() {
                if !is_arabic(c) && !unusable(c) {
                    if gap
                        && c.is_alphanumeric()
                        && spoken
                            .chars()
                            .next_back()
                            .is_some_and(char::is_alphanumeric)
                    {
                        spoken.push(' ');
                    }
                    gap = false;
                    fold(c, &mut spoken);
                } else {
                    gap |= is_arabic(c);
                }
            }
        }
        let spoken = spoken.split_whitespace().collect::<Vec<_>>().join(" ");
        if spoken.is_empty() {
            continue;
        }
        let reconnect = english
            && previous.as_ref().is_some_and(|(prev, text)| {
                let before = &sentence.words[*prev];
                let hyphen = text.ends_with(['-', '\u{2010}'])
                    && text.chars().rev().nth(1).is_some_and(is_latin);
                let soft = before.text.ends_with('\u{00ad}')
                    && text.chars().next_back().is_some_and(is_latin);
                *prev + 1 == index
                    && before.block == word.block
                    && before.line != word.line
                    && (hyphen || soft)
                    && spoken.chars().next().is_some_and(is_latin)
            });
        if reconnect {
            if result.text.ends_with(['-', '\u{2010}']) {
                result.text.pop();
            }
            if let Some(previous) = result.words.last_mut()
                && previous.text.ends_with(['-', '\u{2010}'])
            {
                previous.text.pop();
            }
        } else if !result.text.is_empty() {
            result.text.push(' ');
        }
        result.text.push_str(&spoken);
        let mut prepared = word.clone();
        prepared.source_end = Some(word.end());
        prepared.text.clone_from(&spoken);
        previous = Some((index, spoken));
        result.words.push(prepared);
        result.source_indices.push(index);
    }
    if result.text.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | ','
                    | '!'
                    | '?'
                    | ':'
                    | ';'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '"'
                    | '\''
                    | '-'
                    | '\u{2013}'
                    | '\u{2014}'
                    | '\u{2018}'
                    | '\u{2019}'
                    | '\u{201c}'
                    | '\u{201d}'
                    | '\u{2026}'
            )
    }) && sentence.words.iter().any(|word| {
        word.text.chars().any(is_arabic) || word.glyphs.iter().any(|glyph| legacy(&glyph.font))
    }) {
        result.text.clear();
        result.words.clear();
        result.source_indices.clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ReadingGlyph, WordBox};
    use std::sync::Arc;

    fn font(sample: &str, arabic: usize, latin: usize) -> Arc<PdfFont> {
        Arc::new(PdfFont {
            name: "Synthetic".into(),
            sample: sample.into(),
            arabic_mappings: arabic,
            latin_mappings: latin,
            ..Default::default()
        })
    }
    fn word(text: &str, font: &Arc<PdfFont>, start: usize) -> ReadingWord {
        ReadingWord {
            text: text.into(),
            start,
            bounds: WordBox {
                x: start as f64,
                y: 1.0,
                width: 10.0,
                height: 8.0,
            },
            glyphs: text
                .chars()
                .map(|character| ReadingGlyph {
                    character,
                    font: font.clone(),
                    bounds: WordBox::default(),
                })
                .collect(),
            ..Default::default()
        }
    }
    fn english() -> Voice {
        Voice {
            locale: "en-US".into(),
            ..Default::default()
        }
    }

    #[test]
    fn skipped_arabic_does_not_leave_punctuation_only_speech_clips() {
        let prepare_text = |text| {
            prepare(
                &Sentence {
                    words: crate::text::parse_draft(text)
                        .into_iter()
                        .flat_map(|s| s.words)
                        .collect(),
                },
                &english(),
            )
        };
        let skipped = prepare_text("(\u{639}\u{631}\u{628}\u{64a}) .?!");
        assert!(skipped.text.is_empty());
        assert!(skipped.words.is_empty());
        assert!(skipped.source_indices.is_empty());
        assert_eq!(
            prepare_text("\u{639}\u{631}\u{628}\u{64a} C# 4 * 6").text,
            "C# 4 * 6"
        );
        assert_eq!(prepare_text("...").text, "...");
    }

    #[test]
    fn arabic_samples_identify_legacy_fonts_without_dictionary_hints() {
        let ar = font("ابت C\u{661}E ?\u{7}$ #", 0, 0);
        let en = font("English F2, 5% + tax C# #12 #topic 4 * 6 remain.", 0, 0);
        let source = Sentence {
            words: vec![
                word("English", &en, 0),
                word("C\u{661}E", &ar, 8),
                word("#", &ar, 13),
                word("F2, 5% + tax C# #12 #topic 4 * 6 remain.", &en, 15),
            ],
        };
        let prepared = prepare(&source, &english());
        assert_eq!(
            prepared.text,
            "English F2, 5% + tax C# #12 #topic 4 * 6 remain."
        );
        assert_eq!(prepared.source_indices, [0, 3]);
        assert_eq!(prepared.words[1].start, source.words[3].start);
        assert_eq!(source.words[1].text, "C\u{661}E");
    }

    #[test]
    fn dominant_corruption_overrides_accidental_latin_runs_but_not_shared_english() {
        let controls = "\u{4}\u{4}\u{15}\u{18}\u{4}";
        assert!(legacy(&font(&format!("{controls}ABC#"), 2, 0)));
        assert!(legacy(&font(&format!("بت{controls}ABC#"), 0, 0)));
        assert!(!legacy(&font(&format!("{controls}ABC#"), 0, 0)));
        assert!(!legacy(&font(
            &format!("بت We go by bus. {controls}"),
            2,
            0
        )));
        assert!(!legacy(&font("بت AB", 2, 0)));
        assert!(legacy(&font("بت A\tB", 2, 0)));
    }

    #[test]
    fn sparse_dictionary_keeps_tabs_from_joining_latin_glyphs() {
        let arabic = font("ب ت %\tF\t2\tF A B", 2, 0);
        let latin = font("Genuine English text", 0, 26);
        let words = vec![
            word("Before", &latin, 0),
            word("%", &arabic, 7),
            word("F", &arabic, 9),
            word("2", &arabic, 11),
            word("F", &arabic, 13),
            word("#", &arabic, 15),
            word("after", &latin, 17),
        ];
        let s = Sentence { words };
        let p = prepare(&s, &english());
        assert_eq!(p.text, "Before after");
        assert_eq!(p.source_indices, [0, 6]);
        assert_eq!(p.words[1].start, 17);
        assert_eq!(p.words[1].bounds.x, s.words[6].bounds.x);
        assert_eq!(s.words.len(), 7);
    }

    #[test]
    fn mixed_fonts_reordered_arabic_and_separate_punctuation_keep_english() {
        let ar = font("بت 4 * #", 2, 0);
        let en = font("English letters", 0, 26);
        let mut mixed = word("Read", &en, 0);
        mixed.text.push_str("#ﺏ4*");
        mixed.glyphs.extend(word("#ﺏ4*", &ar, 4).glyphs);
        let s = Sentence {
            words: vec![
                word("(", &en, 0),
                mixed,
                word(")", &en, 10),
                word("English", &en, 12),
            ],
        };
        assert_eq!(prepare(&s, &english()).text, "( Read ) English");
        // A returned batch with a different logical order cannot authorize deleting Latin.
        let mut reordered = s.clone();
        reordered.words[1].text = "4*Readﺏ#".into();
        assert_eq!(prepare(&reordered, &english()).text, "( Read ) English");
        reordered.words[1].text = "4*ReadEXTRAﺏ#".into();
        assert!(prepare(&reordered, &english()).text.contains("ReadEXTRA"));
        let mut joined = word("Read", &en, 0);
        joined.text.push_str("#again");
        joined.glyphs.extend(word("#", &ar, 4).glyphs);
        joined.glyphs.extend(word("again", &en, 5).glyphs);
        assert_eq!(
            prepare(
                &Sentence {
                    words: vec![joined]
                },
                &english()
            )
            .text,
            "Read again"
        );
    }

    #[test]
    fn genuine_symbols_shared_fonts_and_transliterations_survive() {
        let shared = font("English ب ت \u{1}\u{2}\u{3}\u{4}", 20, 2);
        let s = Sentence {
            words: vec![
                word("F2 5% + tax C# #12 #topic 4 * 6", &shared, 0),
                word("Ḥāfiẓ Æsir Œuvre Straße ﬃ", &shared, 40),
            ],
        };
        let p = prepare(&s, &english());
        assert_eq!(
            p.text,
            "F2 5% + tax C# #12 #topic 4 * 6 Hafiz AEsir OEuvre Strasse ffi"
        );
        assert_eq!(p.words[1].text, "Hafiz AEsir OEuvre Strasse ffi");
        assert_eq!(p.words[1].end(), s.words[1].end());
        assert_eq!(s.words[1].text, "Ḥāfiẓ Æsir Œuvre Straße ﬃ");
    }

    #[test]
    fn normalized_timing_words_keep_source_spans_and_split_rejoined_boundaries() {
        let f = font("English names", 0, 26);
        let mut words = vec![
            word("Æsir", &f, 10),
            word("Ha\u{304}fi\u{323}z", &f, 20),
            word("trans-", &f, 30),
            word("lation", &f, 40),
            word("works", &f, 50),
        ];
        words[3].line = 1;
        words[4].line = 1;
        let source = Sentence { words };
        let prepared = prepare(&source, &english());
        assert_eq!(prepared.text, "AEsir Hafiz translation works");
        assert_eq!(
            prepared
                .words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>(),
            ["AEsir", "Hafiz", "trans", "lation", "works"]
        );
        for (word, original) in prepared.words.iter().zip(&source.words) {
            assert_eq!((word.start, word.end()), (original.start, original.end()));
            assert_eq!(word.bounds.x, original.bounds.x);
        }
        assert_eq!(source.words[0].text, "Æsir");
        assert_eq!(source.words[1].text, "Ha\u{304}fi\u{323}z");
        assert_eq!(source.words[2].text, "trans-");
        let boundaries = [
            ("AEsir", 100.0, 100.0),
            ("Hafiz", 400.0, 200.0),
            ("translation", 900.0, 440.0),
            ("works", 1500.0, 100.0),
        ]
        .map(
            |(word, offset_ms, duration_ms)| crate::models::WordBoundary {
                word: word.into(),
                offset_ms,
                duration_ms,
            },
        );
        let timings = crate::text::align(&prepared.words, &boundaries, 1700.0);
        assert_eq!(
            timings.iter().map(|t| (t.start, t.end)).collect::<Vec<_>>(),
            [
                (100.0, 200.0),
                (400.0, 600.0),
                (900.0, 1100.0),
                (1100.0, 1340.0),
                (1500.0, 1600.0)
            ]
        );
    }

    #[test]
    fn controls_require_arabic_evidence_and_exclude_layout() {
        assert!(!legacy(&font("A\tB\nC\r\u{1}\u{2}\u{3}", 0, 0)));
        assert!(legacy(&font("ب\tF\tF\tF", 0, 0)));
        assert!(legacy(&font("ب\u{1}\u{2}\u{3}\u{4}AB", 0, 0)));
        assert!(!legacy(&font("4 *", 2, 1)));
        let f = font("English", 0, 0);
        let s = Sentence {
            words: vec![word("A\u{e000}\u{fffd}\u{0378}\u{1}B", &f, 0)],
        };
        assert_eq!(prepare(&s, &english()).text, "AB");
    }

    #[test]
    fn arabic_and_unknown_voices_are_not_filtered() {
        let f = font("بت % F", 2, 0);
        let s = Sentence {
            words: vec![word("بِسم % F", &f, 0)],
        };
        for locale in ["ar-SA", "", "fr-FR", "eng", "enochian"] {
            assert_eq!(
                prepare(
                    &s,
                    &Voice {
                        locale: locale.into(),
                        ..Default::default()
                    }
                )
                .text,
                s.text()
            );
        }
    }

    #[test]
    fn reflow_and_dehyphenation_retain_both_original_highlight_spans() {
        let f = font("English text", 0, 26);
        let first = word("trans-", &f, 12);
        let mut second = word("lation", &f, 19);
        second.line = 1;
        let s = Sentence {
            words: vec![first, second],
        };
        let p = prepare(&s, &english());
        assert_eq!(p.text, "translation");
        assert_eq!(p.source_indices, [0, 1]);
        assert_eq!(p.words[0].end(), 18);
        assert_eq!(p.words[0].text, "trans");
        assert_eq!(p.words[1].text, "lation");
        assert_eq!(p.words[1].start, 19);
        let mut soft = s;
        soft.words[0] = word("trans\u{ad}", &f, 12);
        assert_eq!(prepare(&soft, &english()).text, "translation");
    }
}
