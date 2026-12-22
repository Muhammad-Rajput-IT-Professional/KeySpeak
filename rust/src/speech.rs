use crate::{
    edge::Edge,
    local::{Local, ModelStore, load_key, reject_link},
    models::{AudioClip, Voice},
    rules::{Rules, atomic_write},
    voices,
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// Blocking speech backend. Keep this on a worker thread; &mut self serializes
/// generation, model installation/deletion, and cache maintenance.
pub struct SpeechService {
    root: PathBuf,
    cache: PathBuf,
    models: ModelStore,
    edge: Edge,
    local: Option<Local>,
}

impl SpeechService {
    pub fn new(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let root = root.canonicalize()?;
        let cache = root.join("cache");
        reject_link(&cache)?;
        fs::create_dir_all(&cache)?;
        let models = ModelStore::new(&root)?;
        Rules::load(&root)?;
        Ok(Self {
            root,
            cache,
            models,
            edge: Edge::default(),
            local: None,
        })
    }

    pub fn voices(&mut self, refresh: bool) -> Result<Vec<Voice>> {
        reject_link(&self.cache)?;
        let path = self.cache.join("native-voices.json");
        let cached = || -> Option<Vec<Voice>> {
            let voices: Vec<Voice> = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            (!voices.is_empty()
                && voices
                    .iter()
                    .all(|v| v.engine == "cloud" && !v.id.is_empty()))
            .then_some(voices)
        };
        let mut cloud = if !refresh {
            cached()
                .or_else(|| self.edge.voices().ok())
                .unwrap_or_else(voices::fallback)
        } else {
            self.edge
                .voices()
                .ok()
                .or_else(cached)
                .unwrap_or_else(voices::fallback)
        };
        cloud.sort_by(|a, b| {
            (!a.locale.starts_with("en-"), &a.locale, &a.name).cmp(&(
                !b.locale.starts_with("en-"),
                &b.locale,
                &b.name,
            ))
        });
        // A read-only cache must not prevent use of an otherwise valid catalog.
        let _ = atomic_write(&path, &serde_json::to_vec_pretty(&cloud)?);
        cloud.extend(voices::local());
        Ok(cloud)
    }

    pub fn synthesize(
        &mut self,
        text: &str,
        voice: &Voice,
        speed: f64,
        pitch: i32,
        volume: i32,
        cancel: &AtomicBool,
    ) -> Result<AudioClip> {
        check_cancel(cancel)?;
        // Reload persisted rules so the separate rules editor and background
        // speech worker observe the same state without sharing mutable lists.
        let text = Rules::load(&self.root)?.apply(text);
        if text.trim().is_empty() {
            return Ok(AudioClip::default());
        }
        self.synthesize_raw(&text, voice, speed, pitch, volume, cancel)
    }

    /// Speak an already transformed rules-preview result without applying the
    /// saved rules a second time.
    pub fn synthesize_raw(
        &mut self,
        text: &str,
        voice: &Voice,
        speed: f64,
        pitch: i32,
        volume: i32,
        cancel: &AtomicBool,
    ) -> Result<AudioClip> {
        check_cancel(cancel)?;
        reject_link(&self.cache)?;
        ensure!(speed.is_finite(), "Speech speed must be finite");
        let speed = speed.clamp(0.5, 2.0);
        ensure!(
            !text.trim().is_empty(),
            "No speakable text remains after applying pronunciation rules"
        );
        let text = text.to_owned();
        ensure!(
            matches!(voice.engine.as_str(), "cloud" | "kokoro" | "piper"),
            "Unknown speech engine: {}",
            voice.engine
        );
        let extension = if voice.engine == "cloud" {
            "mp3"
        } else {
            "wav"
        };
        let key = cache_key(&text, voice, speed, pitch, volume);
        let path = self.cache.join(format!("{key}.{extension}"));
        let metadata = PathBuf::from(format!("{}.json", path.display()));
        if voice.engine == "cloud" {
            self.unload();
        }
        if fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0)
            && let Ok(bytes) = fs::read(&metadata)
            && let Ok(mut clip) = serde_json::from_slice::<AudioClip>(&bytes)
            && clip.speech_text == text
            && clip.duration_ms.is_finite()
            && (0.5..=2.0).contains(&clip.playback_rate)
            && clip.word_boundaries.iter().all(|w| {
                w.offset_ms.is_finite()
                    && w.duration_ms.is_finite()
                    && w.offset_ms >= 0.0
                    && w.duration_ms >= 0.0
            })
        {
            check_cancel(cancel)?;
            // Do not trust a serialized cache path (it can come from
            // another installation or be manually modified).
            clip.path = path.to_string_lossy().into_owned();
            if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
            return Ok(clip);
        }
        let clip = if voice.engine == "cloud" {
            let (audio, word_boundaries) = self
                .edge
                .synthesize(&text, &voice.id, speed, pitch, volume, cancel)?;
            ensure!(!audio.is_empty(), "The cloud voice returned no audio");
            check_cancel(cancel)?;
            atomic_write(&path, &audio)?;
            AudioClip {
                path: path.to_string_lossy().into_owned(),
                speech_text: text,
                word_boundaries,
                duration_ms: audio.len() as f64 * 8.0 / 48.0,
                playback_rate: 1.0,
            }
        } else {
            let directory = self.models.directory(voice)?;
            let key = load_key(voice);
            if self.local.as_ref().is_none_or(|local| local.key != key) {
                self.unload();
                check_cancel(cancel)?;
                self.local = Some(Local::load(&directory, voice)?);
            }
            // Pitch/volume are cloud prosody controls, as in the native Core.
            self.local
                .as_mut()
                .unwrap()
                .synthesize(&text, voice, speed, &path, cancel)?
        };
        check_cancel(cancel)?;
        atomic_write(&metadata, &serde_json::to_vec_pretty(&clip)?)?;
        Ok(clip)
    }

    pub fn unload(&mut self) {
        self.local = None;
    }

    pub fn prune(&self) -> Result<()> {
        reject_link(&self.cache)?;
        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 86400);
        for entry in fs::read_dir(&self.cache)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_file()
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("mp3" | "wav")
                )
                && entry.metadata()?.modified().is_ok_and(|time| time < cutoff)
                && fs::remove_file(&path).is_ok()
            {
                let _ = fs::remove_file(PathBuf::from(format!("{}.json", path.display())));
            }
        }
        Ok(())
    }

    pub fn install_model(
        &mut self,
        voice: &Voice,
        progress: &mut dyn FnMut(f64, String),
        cancel: &AtomicBool,
    ) -> Result<()> {
        self.models.install(voice, progress, cancel)
    }

    pub fn delete_model(&mut self, voice: &Voice) -> Result<()> {
        // Kokoro speakers share a model bundle; unload before deleting any one.
        self.unload();
        self.models.delete(voice)
    }

    pub fn model_installed(&self, voice: &Voice) -> bool {
        self.models.installed(voice)
    }

    pub fn clear_cache(&mut self, keep: Option<&Path>) -> Result<()> {
        reject_link(&self.cache)?;
        let keep = keep.map(|p| {
            let p = if p.is_absolute() {
                p.to_owned()
            } else {
                std::env::current_dir().unwrap_or_default().join(p)
            };
            p.canonicalize()
                .unwrap_or(p)
                .to_string_lossy()
                .to_lowercase()
        });
        for entry in fs::read_dir(&self.cache)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.contains("voices") {
                continue;
            }
            if !matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("mp3" | "wav" | "json" | "tmp")
            ) {
                continue;
            }
            let folded = path.to_string_lossy().to_lowercase();
            if keep
                .as_ref()
                .is_some_and(|k| folded == *k || folded == format!("{k}.json"))
            {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {}
                // A media player may still have the file open.
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                    ) => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("Clearing {}", path.display()));
                }
            }
        }
        Ok(())
    }
}

pub fn cached(
    root: &Path,
    text: &str,
    voice: &Voice,
    speed: f64,
    pitch: i32,
    volume: i32,
) -> Result<Option<AudioClip>> {
    let root = root.canonicalize()?;
    let text = Rules::load(&root)?.apply(text);
    if text.trim().is_empty() {
        return Ok(Some(AudioClip::default()));
    }
    let cache = root.join("cache");
    reject_link(&cache)?;
    let key = cache_key(&text, voice, speed.clamp(0.5, 2.0), pitch, volume);
    let extension = if voice.engine == "cloud" {
        "mp3"
    } else {
        "wav"
    };
    let path = cache.join(format!("{key}.{extension}"));
    let metadata = PathBuf::from(format!("{}.json", path.display()));
    if !fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Ok(None);
    }
    let Ok(bytes) = fs::read(metadata) else {
        return Ok(None);
    };
    let Ok(mut clip) = serde_json::from_slice::<AudioClip>(&bytes) else {
        return Ok(None);
    };
    if clip.speech_text != text
        || !clip.duration_ms.is_finite()
        || !(0.5..=2.0).contains(&clip.playback_rate)
        || clip.word_boundaries.iter().any(|w| {
            !w.offset_ms.is_finite()
                || !w.duration_ms.is_finite()
                || w.offset_ms < 0.0
                || w.duration_ms < 0.0
        })
    {
        return Ok(None);
    }
    clip.path = path.to_string_lossy().into_owned();
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
    Ok(Some(clip))
}

pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(
        !cancel.load(Ordering::Relaxed),
        "Speech operation cancelled"
    );
    Ok(())
}

fn cache_key(text: &str, voice: &Voice, speed: f64, pitch: i32, volume: i32) -> String {
    let version = if voice.engine == "cloud" {
        "native-v1"
    } else if voice.engine == "piper" {
        "native-piper-v4"
    } else {
        "native-local-v3"
    };
    let input = format!(
        "{version}|{text}|{}|{}|{speed}|{pitch:+}Hz|{volume:+}%",
        voice.engine, voice.id
    );
    hex::encode_upper(Sha256::digest(input.as_bytes()))[..24].to_owned()
}

/// Bound chunks in UTF-16 units without ever splitting a Unicode scalar.
pub fn chunk(text: &str, limit: usize) -> Vec<String> {
    let limit = limit.max(2);
    let mut result = Vec::new();
    let mut current = String::new();
    let mut length = 0;
    for token in text.split_whitespace() {
        let mut word = token;
        let mut word_length = word.encode_utf16().count();
        if !current.is_empty() && length + word_length + 1 > limit {
            result.push(std::mem::take(&mut current));
            length = 0;
        }
        while word_length > limit {
            let mut units = 0;
            let end = word
                .char_indices()
                .find_map(|(i, c)| {
                    if units + c.len_utf16() > limit {
                        Some(i)
                    } else {
                        units += c.len_utf16();
                        None
                    }
                })
                .unwrap_or(word.len());
            result.push(word[..end].to_owned());
            word = &word[end..];
            word_length -= units;
        }
        if !current.is_empty() {
            current.push(' ');
            length += 1;
        }
        current.push_str(word);
        length += word_length;
        if length >= limit || (length > limit / 2 && word.ends_with(['.', '!', '?', ':', ';', ',']))
        {
            result.push(std::mem::take(&mut current));
            length = 0;
        }
    }
    if !current.is_empty() {
        result.push(current);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_root(test: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("speech-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&root)?;
        let result = test(&root);
        fs::remove_dir_all(&root)?;
        result
    }

    #[test]
    fn chunks_long_and_unicode_words() {
        let text = std::iter::repeat_n("Long text, for native speech.", 60)
            .collect::<Vec<_>>()
            .join(" ");
        let chunks = chunk(&text, 220);
        assert!(
            chunks
                .iter()
                .all(|c| !c.is_empty() && c.encode_utf16().count() <= 220)
        );
        assert_eq!(chunks.join(" "), text);
        let text = "😀".repeat(500);
        let chunks = chunk(&text, 221);
        assert!(
            chunks
                .iter()
                .all(|c| !c.is_empty() && c.encode_utf16().count() <= 221)
        );
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn cache_rules_cancellation_and_selective_cleanup() -> Result<()> {
        with_root(|root| {
            let mut speech = SpeechService::new(root)?;
            let voice = voices::fallback().remove(0);
            let text = "Azure Monitor Agent";
            let key = cache_key(text, &voice, 1.0, 0, 0);
            let audio = speech.cache.join(format!("{key}.mp3"));
            fs::write(&audio, b"cached audio")?;
            let clip = AudioClip {
                path: "untrusted-path".into(),
                speech_text: text.into(),
                duration_ms: 1000.0,
                ..Default::default()
            };
            atomic_write(
                &PathBuf::from(format!("{}.json", audio.display())),
                &serde_json::to_vec(&clip)?,
            )?;
            let cached = speech.synthesize("AMA", &voice, 1.0, 0, 0, &AtomicBool::new(false))?;
            assert_eq!(cached.path, audio.to_string_lossy());
            assert!(
                speech
                    .synthesize("AMA", &voice, 1.0, 0, 0, &AtomicBool::new(true))
                    .is_err()
            );
            fs::write(speech.cache.join("old.wav"), b"remove")?;
            fs::write(speech.cache.join("native-voices.json"), b"[]")?;
            speech.clear_cache(Some(&audio))?;
            assert!(audio.exists());
            assert!(PathBuf::from(format!("{}.json", audio.display())).exists());
            assert!(!speech.cache.join("old.wav").exists());
            assert!(speech.cache.join("native-voices.json").exists());
            speech.clear_cache(None)?;
            assert!(!audio.exists());
            assert!(speech.root.join("data").is_dir());
            Ok(())
        })
    }

    #[test]
    fn prepared_audio_lookup_respects_settings_and_preserves_recent_cache() -> Result<()> {
        with_root(|root| {
            let speech = SpeechService::new(root)?;
            let voice = voices::fallback().remove(0);
            let key = cache_key("Azure Monitor Agent", &voice, 1.0, 0, 0);
            let audio = speech.cache.join(format!("{key}.mp3"));
            let metadata = PathBuf::from(format!("{}.json", audio.display()));
            fs::write(&audio, b"prepared audio")?;
            atomic_write(
                &metadata,
                &serde_json::to_vec(&AudioClip {
                    path: "old-installation-path".into(),
                    speech_text: "Azure Monitor Agent".into(),
                    duration_ms: 1000.0,
                    ..Default::default()
                })?,
            )?;
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 86400);
            fs::OpenOptions::new()
                .write(true)
                .open(&audio)?
                .set_modified(old)?;
            assert_eq!(
                cached(root, "AMA", &voice, 1.0, 0, 0)?.unwrap().path,
                audio.to_string_lossy()
            );
            assert!(cached(root, "AMA", &voice, 1.5, 0, 0)?.is_none());
            assert!(cached(root, "AMA", &voice, 1.0, 5, 0)?.is_none());
            let stale = speech.cache.join("stale.wav");
            fs::write(&stale, b"old audio")?;
            fs::write(speech.cache.join("stale.wav.json"), b"metadata")?;
            fs::OpenOptions::new()
                .write(true)
                .open(&stale)?
                .set_modified(old)?;
            fs::write(speech.cache.join("fresh.wav"), b"recent audio")?;
            speech.prune()?;
            assert!(audio.exists());
            assert!(metadata.exists());
            assert!(!stale.exists());
            assert!(!speech.cache.join("stale.wav.json").exists());
            assert!(speech.cache.join("fresh.wav").exists());
            let mut rules = Rules::load(root)?;
            rules.rules.clear();
            rules.save()?;
            assert!(cached(root, "AMA", &voice, 1.0, 0, 0)?.is_none());
            Ok(())
        })
    }

    #[test]
    fn rules_can_silence_a_sentence_without_an_engine_request() -> Result<()> {
        with_root(|root| {
            let mut rules = Rules::load(root)?;
            rules.rules = vec![crate::models::SpeechRule {
                pattern: "silence".into(),
                replacement: String::new(),
                ..Default::default()
            }];
            rules.save()?;
            let mut speech = SpeechService::new(root)?;
            let voice = voices::fallback().remove(0);
            assert!(
                speech
                    .synthesize("silence", &voice, 1.0, 0, 0, &AtomicBool::new(false))?
                    .path
                    .is_empty()
            );
            assert!(
                cached(root, "silence", &voice, 1.0, 0, 0)?
                    .unwrap()
                    .path
                    .is_empty()
            );
            Ok(())
        })
    }

    #[test]
    fn deleting_models_never_touches_documents_or_cache() -> Result<()> {
        with_root(|root| {
            let mut speech = SpeechService::new(root)?;
            let voice = voices::local().remove(0);
            let bundle = speech
                .root
                .join("data")
                .join("models")
                .join("native")
                .join(voices::bundle(&voice)?);
            fs::create_dir_all(&bundle)?;
            fs::write(bundle.join("incomplete.onnx"), b"model")?;
            fs::write(speech.root.join("data").join("library.json"), b"library")?;
            fs::write(speech.cache.join("keep.wav"), b"audio")?;
            speech.delete_model(&voice)?;
            assert!(!bundle.exists());
            assert!(speech.root.join("data").join("library.json").exists());
            assert!(speech.cache.join("keep.wav").exists());
            let mut malicious = voice.clone();
            malicious.id = r"..\..\documents".into();
            assert!(speech.delete_model(&malicious).is_err());
            Ok(())
        })
    }

    #[test]
    fn preview_does_not_apply_non_idempotent_saved_rules_twice() -> Result<()> {
        with_root(|root| {
            let mut rules = Rules::load(root)?;
            rules.rules = vec![crate::models::SpeechRule {
                pattern: "cat".into(),
                replacement: "cat cat".into(),
                ..Default::default()
            }];
            rules.save()?;
            let mut speech = SpeechService::new(root)?;
            let voice = voices::fallback().remove(0);
            let text = "cat cat";
            let key = cache_key(text, &voice, 1.0, 0, 0);
            let path = speech.cache.join(format!("{key}.mp3"));
            fs::write(&path, b"cached preview")?;
            let clip = AudioClip {
                path: path.to_string_lossy().into_owned(),
                speech_text: text.into(),
                duration_ms: 1000.0,
                ..Default::default()
            };
            atomic_write(
                &PathBuf::from(format!("{}.json", path.display())),
                &serde_json::to_vec(&clip)?,
            )?;
            let cancel = AtomicBool::new(false);
            assert_eq!(
                speech
                    .synthesize_raw(text, &voice, 1.0, 0, 0, &cancel)?
                    .speech_text,
                text
            );
            assert_eq!(
                speech.synthesize("cat", &voice, 1.0, 0, 0, &cancel)?.path,
                clip.path
            );
            Ok(())
        })
    }

    #[test]
    #[ignore = "Uses the live cloud speech service"]
    fn live_cloud_audio_word_boundaries_and_cache() -> Result<()> {
        with_root(|root| {
            let mut speech = SpeechService::new(root)?;
            assert!(speech.voices(true)?.len() > 100);
            let voice = voices::fallback().remove(0);
            let cancel = AtomicBool::new(false);
            let clip = speech.synthesize(
                "Welcome to Speakaloud. This is a Rust speech test.",
                &voice,
                1.0,
                0,
                0,
                &cancel,
            )?;
            assert!(fs::metadata(&clip.path)?.len() > 1000);
            assert!(!clip.word_boundaries.is_empty());
            assert!(clip.word_boundaries.iter().all(|w| w.duration_ms > 0.0));
            let cached = speech.synthesize(&clip.speech_text, &voice, 1.0, 0, 0, &cancel)?;
            assert_eq!(cached.path, clip.path);
            Ok(())
        })
    }

    #[test]
    #[ignore = "Needs bundled sherpa 1.12.20 DLLs; may download model bundles"]
    fn live_kokoro_and_piper_load_generate_unload_reload() -> Result<()> {
        let _guard = crate::local::NATIVE_TEST_LOCK.lock().unwrap();
        with_root(|root| {
            let mut speech = SpeechService::new(root)?;
            let cancel = AtomicBool::new(false);
            for id in ["af_bella", "en_US-lessac-high"] {
                let voice = voices::local().into_iter().find(|v| v.id == id).unwrap();
                speech.install_model(&voice, &mut |_, _| {}, &cancel)?;
                assert!(speech.model_installed(&voice));
                let clip = speech.synthesize(
                    "Welcome to Speakaloud. A real offline Rust speech test.",
                    &voice,
                    1.0,
                    0,
                    0,
                    &cancel,
                )?;
                assert!(fs::metadata(&clip.path)?.len() > 1000);
                assert!(clip.duration_ms > 500.0);
                assert!(!clip.word_boundaries.is_empty());
                assert!(speech.local.is_some());
                speech.unload();
                assert!(speech.local.is_none());
                let clip = speech.synthesize(
                    "The unloaded voice can be loaded again.",
                    &voice,
                    1.25,
                    0,
                    0,
                    &cancel,
                )?;
                assert!(clip.duration_ms > 500.0);
                let cancelled = std::sync::Arc::new(AtomicBool::new(false));
                let worker_cancel = cancelled.clone();
                let cancellation = std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    worker_cancel.store(true, Ordering::Relaxed);
                });
                let result = speech.synthesize(
                    &"Cancel this long offline generation. ".repeat(100),
                    &voice,
                    1.0,
                    0,
                    0,
                    &cancelled,
                );
                cancellation.join().unwrap();
                assert!(result.is_err());
                speech.unload();
            }
            Ok(())
        })
    }
}
