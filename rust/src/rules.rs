use crate::models::SpeechRule;
use anyhow::{Context, Result};
use fancy_regex::{Captures, Regex, RegexBuilder};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Rules {
    pub rules: Vec<SpeechRule>,
    path: PathBuf,
}

impl Rules {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("data").join("rules.json");
        fs::create_dir_all(path.parent().unwrap())?;
        let rules = match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Option<Vec<SpeechRule>>>(
                text.trim_start_matches('\u{feff}'),
            ) {
                Ok(Some(rules)) => rules,
                Ok(None) => Self::defaults(),
                Err(_) => {
                    fs::copy(
                        &path,
                        path.with_extension(format!(
                            "json.invalid-{}",
                            uuid::Uuid::new_v4().simple()
                        )),
                    )?;
                    Self::defaults()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::defaults(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self { rules, path })
    }

    pub fn save(&self) -> Result<()> {
        atomic_write(&self.path, &serde_json::to_vec_pretty(&self.rules)?)
    }

    pub fn reset(&mut self) -> Result<()> {
        self.rules = Self::defaults();
        self.save()
    }

    pub fn compile(rule: &SpeechRule) -> Result<Regex> {
        let mut pattern = if rule.kind == "dictionary" {
            regex::escape(&rule.pattern)
        } else {
            rule.pattern.clone()
        };
        if rule.kind == "dictionary" && rule.match_whole_word {
            pattern = format!(r"\b{pattern}\b");
        }
        // fancy-regex accepts Python named groups and backreferences as well as
        // .NET's (?<name>...) / \k<name> forms.
        if !rule.case_sensitive {
            pattern = format!("(?i:{pattern})");
        }
        Ok(RegexBuilder::new(&pattern)
            .backtrack_limit(1_000_000)
            .build()?)
    }

    pub fn apply(&self, text: &str) -> String {
        self.apply_with_labels(text).0
    }

    pub fn apply_with_labels(&self, text: &str) -> (String, Vec<String>) {
        let mut text = text.to_owned();
        let mut applied = Vec::new();
        for rule in &self.rules {
            if !rule.enabled || rule.pattern.is_empty() {
                continue;
            }
            let Ok(regex) = Self::compile(rule) else {
                continue;
            };
            let mut result = String::new();
            let mut end = 0;
            let mut failed = false;
            for captures in regex.captures_iter(&text) {
                let Ok(captures) = captures else {
                    failed = true;
                    break;
                };
                let matched = captures.get(0).unwrap();
                result.push_str(&text[end..matched.start()]);
                result.push_str(&expand(&rule.replacement, &captures));
                end = matched.end();
            }
            if failed {
                continue;
            }
            result.push_str(&text[end..]);
            if result != text {
                applied.push(rule.label.clone());
                text = result;
            }
        }
        (
            text.split_whitespace().collect::<Vec<_>>().join(" "),
            applied,
        )
    }

    pub fn defaults() -> Vec<SpeechRule> {
        let specs = [
            (
                "rule-prophet-ligature",
                "Arabic ligature -> Peace be upon him",
                r"[\ufdfa]",
                "peace be upon him",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-pbuh",
                "PBUH -> Peace be upon him",
                "PBUH",
                "peace be upon him",
                false,
                false,
                true,
                true,
            ),
            (
                "rule-saw",
                "SAW -> Peace be upon him",
                r"\bS\.?A\.?W\.?\b",
                "peace be upon him",
                true,
                true,
                true,
                false,
            ),
            (
                "rule-swt",
                "SWT -> Subhanahu wa ta'ala",
                r"\bS\.?W\.?T\.?\b",
                "subhanahu wa ta'ala",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-awj",
                "AWJ -> Azza wa jall",
                r"\bA\.?W\.?J\.?\b",
                "azza wa jall",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-ra",
                "RA -> Radiyallahu anhu",
                r"\bR\.?A\.?\b",
                "radiyallahu anhu",
                true,
                true,
                true,
                false,
            ),
            (
                "rule-as",
                "AS -> Alayhis salam",
                r"\bA\.?S\.?\b",
                "alayhis salam",
                true,
                true,
                true,
                false,
            ),
            (
                "rule-citations",
                "Remove citation numbers",
                r"\[\s*\d+(?:\s*[-–,]\s*\d+)*\s*\]",
                "",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-superscript-citations",
                "Remove parenthetical numbers",
                r"\(\s*\d+\s*\)",
                "",
                true,
                false,
                false,
                false,
            ),
            (
                "rule-urls",
                "Simplify URLs",
                r"https?://(?:www\.)?[-a-zA-Z0-9@:%._+~#=]{1,256}\.[a-zA-Z0-9()]{1,6}\b[-a-zA-Z0-9()@:%_+.~#?&/=]*",
                "web link",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-eg",
                "e.g. -> for example",
                r"\b(?:e\.g\.|eg\b)",
                "for example",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-ie",
                "i.e. -> that is",
                r"\b(?:i\.e\.|ie\b)",
                "that is",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-etc",
                "etc. -> et cetera",
                r"\betc\.(?=\s|[!?,.]|$)",
                "et cetera",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-asap",
                "ASAP -> as soon as possible",
                "ASAP",
                "as soon as possible",
                false,
                false,
                true,
                true,
            ),
            (
                "rule-vs",
                "vs. -> versus",
                r"\b(?:vs\.?|versus)\b",
                "versus",
                true,
                false,
                true,
                false,
            ),
            (
                "rule-drs",
                "Dr. -> Doctor",
                r"\bDr\.(?=\s+[A-Z])",
                "Doctor",
                true,
                true,
                true,
                false,
            ),
            (
                "rule-ama",
                "AMA -> Azure Monitor Agent",
                "AMA",
                "Azure Monitor Agent",
                false,
                false,
                true,
                true,
            ),
        ];
        specs
            .into_iter()
            .map(
                |(id, label, pattern, replacement, regex, sensitive, enabled, whole)| SpeechRule {
                    id: id.into(),
                    label: label.into(),
                    kind: if regex { "regex" } else { "dictionary" }.into(),
                    pattern: pattern.into(),
                    replacement: replacement.into(),
                    case_sensitive: sensitive,
                    enabled,
                    match_whole_word: whole,
                },
            )
            .collect()
    }
}

fn expand(replacement: &str, captures: &Captures<'_>) -> String {
    static ESCAPES: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let escapes =
        ESCAPES.get_or_init(|| regex::Regex::new(r"\\g<(\w+)>|\\([1-9]\d*)|\\([\\nrt])").unwrap());
    let mut output = String::new();
    let mut end = 0;
    for escaped in escapes.captures_iter(replacement) {
        let matched = escaped.get(0).unwrap();
        output.push_str(&replacement[end..matched.start()]);
        if let Some(name) = escaped.get(1).or_else(|| escaped.get(2)) {
            let name = name.as_str();
            let captured = name
                .parse::<usize>()
                .ok()
                .filter(|i| *i < captures.len())
                .and_then(|i| captures.get(i))
                .or_else(|| captures.name(name));
            if let Some(captured) = captured {
                output.push_str(captured.as_str());
            }
        } else {
            output.push(match &escaped[3] {
                "n" => '\n',
                "r" => '\r',
                "t" => '\t',
                _ => '\\',
            });
        }
        end = matched.end();
    }
    output.push_str(&replacement[end..]);
    output
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    atomic_write_with(path, |file| {
        use std::io::Write;
        file.write_all(bytes)?;
        Ok(())
    })
}

pub(crate) fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let result: Result<()> = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let from: Vec<u16> = temporary.as_os_str().encode_wide().chain(Some(0)).collect();
            let to: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let ok = unsafe {
                windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                    from.as_ptr(),
                    to.as_ptr(),
                    windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                        | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        #[cfg(not(windows))]
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result.with_context(|| format!("Writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_stream_preserves_previous_file_and_removes_partial_output() -> Result<()> {
        use std::io::Write;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("clip.wav");
        fs::write(&path, b"previous audio")?;
        let result = atomic_write_with(&path, |file| {
            file.write_all(b"partial replacement")?;
            anyhow::bail!("Cancelled")
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path)?, b"previous audio");
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn native_defaults_and_order() {
        let rules = Rules {
            rules: Rules::defaults(),
            path: PathBuf::new(),
        };
        assert_eq!(
            rules.apply("Dr. Smith uses AMA, e.g. for monitoring [1, 2]. PBUH"),
            "Doctor Smith uses Azure Monitor Agent, for example for monitoring . peace be upon him"
        );
        assert_eq!(
            rules.apply("saw as SAW AS ﷺ (25)"),
            "saw as peace be upon him alayhis salam peace be upon him (25)"
        );
    }

    #[test]
    fn legacy_replacements_and_lookarounds() {
        for (pattern, replacement, expected) in [
            (r"(?P<term>foo)", r"\g<term> $5", "foo $5"),
            (r"(foo)", r"\1 ${literal}", "foo ${literal}"),
            ("foo", r"C:\\folder", r"C:\folder"),
            (
                "foo",
                r"\g<unclosed \g<bad-name> \q",
                r"\g<unclosed \g<bad-name> \q",
            ),
            (r"(?<term>foo)(?=\s|$)", r"\g<term>", "foo"),
            (r"(?P<term>fo)(?P=term)", "match", "foo"),
        ] {
            let rules = Rules {
                rules: vec![SpeechRule {
                    kind: "regex".into(),
                    pattern: pattern.into(),
                    replacement: replacement.into(),
                    ..Default::default()
                }],
                path: PathBuf::new(),
            };
            assert_eq!(rules.apply("foo"), expected);
        }
        for pattern in [r"(?P<term>foo)(?P=term)", r"(?<term>foo)\k<term>"] {
            let rule = SpeechRule {
                kind: "regex".into(),
                pattern: pattern.into(),
                replacement: r"\g<term>".into(),
                ..Default::default()
            };
            assert!(Rules::compile(&rule).unwrap().is_match("foofoo").unwrap());
            let rules = Rules {
                rules: vec![rule],
                path: PathBuf::new(),
            };
            assert_eq!(rules.apply("foofoo"), "foo");
        }
    }

    #[test]
    fn invalid_patterns_whole_words_and_save() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("rules-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&root)?;
        let result = (|| -> Result<()> {
            let mut rules = Rules::load(&root)?;
            rules.rules = vec![
                SpeechRule {
                    kind: "regex".into(),
                    pattern: "[".into(),
                    ..Default::default()
                },
                SpeechRule {
                    pattern: "cat".into(),
                    replacement: "dog".into(),
                    match_whole_word: true,
                    ..Default::default()
                },
            ];
            rules.save()?;
            assert_eq!(
                Rules::load(&root)?.apply("cat scatter CAT"),
                "dog scatter dog"
            );
            rules.rules.clear();
            rules.save()?;
            assert_eq!(Rules::load(&root)?.apply("AMA ASAP"), "AMA ASAP");
            Ok(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
}
