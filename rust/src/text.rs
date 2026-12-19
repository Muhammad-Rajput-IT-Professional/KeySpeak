use crate::models::*;
use regex::Regex;
use std::sync::LazyLock;

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S+").unwrap());
static LIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[\u{2022}\-*]|\d+\.)\s+").unwrap());
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[-\u{2022}*\u{2013}\u{2014}]|\d+[.)])$").unwrap());
static INITIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.$|^[A-Z]\.$").unwrap());

pub fn parse_draft(text: &str) -> Vec<Sentence> {
    let mut sentences = Vec::new();
    let mut offset = 0;
    for (line_index, line) in text.split_inclusive('\n').enumerate() {
        let words: Vec<_> = WORD
            .find_iter(line)
            .map(|m| ReadingWord {
                text: m.as_str().into(),
                start: offset + line[..m.start()].encode_utf16().count(),
                line: line_index,
                ..Default::default()
            })
            .collect();
        if LIST.is_match(line.trim_start()) {
            if !words.is_empty() {
                sentences.push(Sentence { words });
            }
        } else {
            sentences.extend(group(words));
        }
        offset += line.encode_utf16().count();
    }
    sentences
}

pub fn group(words: Vec<ReadingWord>) -> Vec<Sentence> {
    const ABBR: &[&str] = &[
        "mr.", "ms.", "mrs.", "dr.", "prof.", "sr.", "jr.", "vs.", "al.", "etc.", "e.g.", "i.e.",
        "approx.", "dept.", "est.", "min.", "max.", "inc.", "ltd.", "co.", "corp.", "ave.", "st.",
        "blvd.", "rd.",
    ];
    let mut result = Vec::new();
    let mut current = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let next = words.get(index + 1);
        let text = word
            .text
            .trim_end_matches(['"', '\'', ')', ']', '}', '\u{bb}', '\u{201d}', '\u{2019}']);
        current.push(word.clone());
        let mut end = text.ends_with(['.', '?', '!'])
            && !ABBR.contains(&text.to_lowercase().as_str())
            && !INITIAL.is_match(text);
        if !end
            && text.ends_with([':', ';'])
            && next.is_none_or(|n| n.line != word.line || n.block != word.block)
        {
            end = true;
        }
        if !end && let Some(n) = next {
            end =
                MARKER.is_match(&n.text) || (n.block != word.block && !wrapped_line(&words, index));
        }
        if end {
            result.push(Sentence {
                words: std::mem::take(&mut current),
            });
        }
    }
    if !current.is_empty() {
        result.push(Sentence { words: current });
    }
    result
}

fn wrapped_line(words: &[ReadingWord], index: usize) -> bool {
    let previous = &words[index];
    let Some(next) = words.get(index + 1) else {
        return false;
    };
    if previous.line == next.line || previous.bounds.height <= 0.0 || next.bounds.height <= 0.0 {
        return false;
    }
    let extent = |line: &[ReadingWord]| {
        line.iter().fold(
            (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY),
            |(left, top, bottom), word| {
                (
                    left.min(word.bounds.x),
                    top.min(word.bounds.y),
                    bottom.max(word.bounds.y + word.bounds.height),
                )
            },
        )
    };
    let first = (0..=index)
        .rev()
        .take_while(|&i| words[i].line == previous.line)
        .last()
        .unwrap();
    let last = (index + 1..words.len())
        .take_while(|&i| words[i].line == next.line)
        .last()
        .unwrap();
    let (left, top, bottom) = extent(&words[first..=index]);
    let (next_left, next_top, next_bottom) = extent(&words[index + 1..=last]);
    let height = (bottom - top).max(next_bottom - next_top);
    let hanging_list = MARKER.is_match(&words[first].text);
    next_top > top + height * 0.4
        && next_top - bottom <= height * 0.9
        && (next_left - left <= height * 0.7 || hanging_list)
}

pub fn tk_to_utf16(text: &str, index: &str) -> usize {
    let Some((line, col)) = index.split_once('.') else {
        return 0;
    };
    let (Ok(line), Ok(col)) = (line.parse::<usize>(), col.parse::<usize>()) else {
        return 0;
    };
    let mut offset = 0;
    for (i, part) in text.split_inclusive('\n').enumerate() {
        if i + 1 == line {
            return offset
                + part
                    .trim_end_matches('\n')
                    .chars()
                    .take(col)
                    .map(char::len_utf16)
                    .sum::<usize>();
        }
        offset += part.encode_utf16().count();
    }
    offset
}

pub fn utf16_to_tk(text: &str, offset: usize) -> String {
    let (mut line, mut column, mut pos) = (1, 0, 0);
    for ch in text.chars() {
        if pos + ch.len_utf16() > offset {
            break;
        }
        pos += ch.len_utf16();
        if ch == '\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    format!("{line}.{column}")
}

pub fn align(
    words: &[ReadingWord],
    boundaries: &[WordBoundary],
    duration_ms: f64,
) -> Vec<WordTiming> {
    let clean = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric() || *c == '_')
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let mut result = vec![None; words.len()];
    let mut pointer = 0;
    for (i, word) in words.iter().enumerate() {
        if result[i].is_some() {
            continue;
        }
        let target = clean(&word.text);
        if target.is_empty() {
            continue;
        }
        'boundaries: for (j, b) in boundaries.iter().enumerate().skip(pointer).take(8) {
            if clean(&b.word) == target {
                result[i] = Some(WordTiming {
                    start: b.offset_ms,
                    end: b.offset_ms + b.duration_ms,
                });
                pointer = j + 1;
                break;
            }
            let boundary = clean(&b.word);
            let mut joined = target.clone();
            for end in i + 1..words.len().min(i + 4) {
                if !boundary.starts_with(&joined) {
                    break;
                }
                joined.push_str(&clean(&words[end].text));
                if joined != boundary {
                    continue;
                }
                // One spoken token can cover two original printed lines. Allocate
                // its duration without collapsing their separate highlight spans.
                let total = joined.chars().count().max(1) as f64;
                let mut consumed = 0;
                for k in i..=end {
                    let length = clean(&words[k].text).chars().count();
                    result[k] = Some(WordTiming {
                        start: b.offset_ms + b.duration_ms * consumed as f64 / total,
                        end: b.offset_ms + b.duration_ms * (consumed + length) as f64 / total,
                    });
                    consumed += length;
                }
                pointer = j + 1;
                break 'boundaries;
            }
        }
    }
    let mut last_end = 0.0;
    let mut i = 0;
    while i < result.len() {
        if let Some(t) = result[i] {
            last_end = t.end;
            i += 1;
            continue;
        }
        let mut next = i + 1;
        while next < result.len() && result[next].is_none() {
            next += 1;
        }
        let next_start = result
            .get(next)
            .and_then(|t| *t)
            .map_or(duration_ms, |t| t.start);
        let step = (next_start - last_end).max(0.0) / (next - i) as f64;
        for (k, item) in result.iter_mut().enumerate().take(next).skip(i) {
            *item = Some(WordTiming {
                start: last_end + (k - i) as f64 * step,
                end: last_end + (k - i + 1) as f64 * step,
            });
        }
        i = next;
    }
    result.into_iter().map(Option::unwrap_or_default).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pdf_visual_wraps_continue_but_paragraphs_and_bullets_stay_separate() {
        let line = |value: &str, line, x, y| {
            value
                .split_whitespace()
                .enumerate()
                .map(move |(i, value)| ReadingWord {
                    text: value.into(),
                    line,
                    block: line,
                    bounds: WordBox {
                        x: x + i as f64 * 30.0,
                        y,
                        width: 25.0,
                        height: 20.0,
                    },
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let words = [
            line("AD automatically publishes the list of", 0, 30.0, 10.0),
            line("services it provides in DNS", 1, 30.0, 42.0),
            line("A new paragraph without punctuation", 2, 30.0, 100.0),
            line("An indented subitem", 3, 50.0, 132.0),
            line("First actual sentence.", 4, 30.0, 200.0),
            line("Second actual sentence!", 5, 30.0, 232.0),
        ]
        .concat();
        let sentences: Vec<_> = group(words).iter().map(Sentence::text).collect();
        assert_eq!(
            sentences,
            [
                "AD automatically publishes the list of services it provides in DNS",
                "A new paragraph without punctuation",
                "An indented subitem",
                "First actual sentence.",
                "Second actual sentence!",
            ]
        );
    }

    #[test]
    fn draft_offsets_are_utf16_and_lists_remain_whole() {
        let text = "Dr. Smith arrived. Next sentence!\n\u{2022} First item. Still same item.\nFinal \u{1f600} line.";
        let s = parse_draft(text);
        assert_eq!(s.len(), 4);
        let wide: Vec<_> = text.encode_utf16().collect();
        for word in s.iter().flat_map(|s| &s.words) {
            assert_eq!(
                String::from_utf16_lossy(&wide[word.start..word.end()]),
                word.text
            );
        }
        assert_eq!(tk_to_utf16("a\u{1f600}b\nnext", "1.2"), 3);
        assert_eq!(utf16_to_tk("a\u{1f600}b\nnext", 3), "1.2");
    }
    #[test]
    fn expanded_pronunciation_interpolates_before_next_match() {
        let words = vec![
            ReadingWord {
                text: "AMA".into(),
                ..Default::default()
            },
            ReadingWord {
                text: "works.".into(),
                ..Default::default()
            },
        ];
        let b: Vec<_> = ["Azure", "Monitor", "Agent", "works"]
            .iter()
            .enumerate()
            .map(|(i, w)| WordBoundary {
                word: w.to_string(),
                offset_ms: i as f64 * 100.0,
                duration_ms: 100.0,
            })
            .collect();
        let t = align(&words, &b, 400.0);
        assert_eq!((t[0].start, t[0].end), (0.0, 300.0));
        assert_eq!((t[1].start, t[1].end), (300.0, 400.0));
    }
}
