use super::*;
use crate::worker::Synthesis;

fn speech_from_word(
    sentence: &Sentence,
    voice: &Voice,
    word: usize,
) -> crate::arabic::PreparedSpeech {
    if voice.engine == "cloud" || word == 0 {
        return crate::arabic::prepare(sentence, voice);
    }
    let start = word.min(sentence.words.len());
    let mut suffix = sentence.clone();
    suffix.words = suffix.words.into_iter().skip(start).collect();
    let mut prepared = crate::arabic::prepare(&suffix, voice);
    for index in &mut prepared.source_indices {
        *index += start;
    }
    prepared
}

fn playback_start(timings: &[WordTiming], start: usize) -> f64 {
    if start == 0 {
        0.0
    } else {
        timings.get(start).map_or(0.0, |time| time.start)
    }
}

fn nearby_speech_plan(
    pages: &BTreeMap<usize, Arc<PageContent>>,
    page: usize,
    sentence: usize,
    voice: &Voice,
) -> Vec<String> {
    let mut candidates: Vec<_> = pages
        .iter()
        .flat_map(|(&page, content)| {
            content
                .sentences
                .iter()
                .enumerate()
                .map(move |(index, text)| (page, index, text))
        })
        .collect();
    candidates.sort_by_key(|&(p, s, _)| {
        if p > page || p == page && s > sentence {
            (0, p - page, s)
        } else {
            (
                1,
                page - p,
                if p == page {
                    sentence - s
                } else {
                    usize::MAX - s
                },
            )
        }
    });
    candidates
        .into_iter()
        .map(|(_, _, text)| crate::arabic::prepare(text, voice).text)
        .filter(|text| !text.trim().is_empty())
        .collect()
}

fn external_speech_queue(
    text: &str,
    voice: &Voice,
    rules: &crate::rules::Rules,
) -> VecDeque<String> {
    let speech = text::parse_draft(text)
        .iter()
        .map(|sentence| rules.apply(&crate::arabic::prepare(sentence, voice).text))
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if speech.is_empty() {
        VecDeque::new()
    } else {
        // Keep punctuation within one clip instead of reopening playback per sentence.
        VecDeque::from([speech])
    }
}

impl App {
    pub(super) fn read_cursor(&mut self) -> Result<()> {
        let position = self.editor.as_ref().map_or(0, |e| e.selection().0);
        self.parse_draft();
        let hit = self.sentences.iter().enumerate().find_map(|(s, sentence)| {
            sentence
                .words
                .iter()
                .position(|w| w.end() > position)
                .map(|w| (s, w))
        });
        if let Some((sentence, word)) = hit {
            self.play(sentence, word)?;
        }
        Ok(())
    }
    pub(super) fn update_player(&self) {
        if let Some(window) = &self.read_along {
            window.set_state(self.synthesizing, self.paused);
            window.set_speed(self.speed);
        }
        set_text(
            self.h(PLAY),
            if self.synthesizing {
                "Cancel"
            } else if (self.playing || self.external_reading) && !self.paused {
                "Pause"
            } else {
                "Play"
            },
        );
        set_text(self.h(SPEED_LABEL), &format!("{:.1}x", self.speed));
        set_text(self.h(VOICE_LABEL), &self.voice.name);
        self.refresh_footer();
    }

    pub(super) fn change_speed(&mut self, speed: f64) -> Result<()> {
        self.speed = speed.clamp(0.5, 3.0);
        self.state.set("native_speed", self.speed)?;
        unsafe {
            SendMessageW(
                self.h(SPEED),
                TBM_SETPOS,
                1,
                (self.speed * 10.0).round() as isize,
            );
        }
        self.update_player();
        if self.external_reading {
            if let (Some(player), Some(clip)) = (&self.player, &self.clip) {
                player.set_rate(clip.playback_rate * self.speed / self.preview_speed)?;
            }
        } else if self.playing {
            unsafe {
                SetTimer(self.hwnd, TIMER_SPEED, 350, None);
            }
        }
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        self.sequence = self.sequence.wrapping_add(1);
        self.cancel.store(true, Ordering::Release);
        if let Some(player) = &self.player {
            player.stop();
        }
        self.playing = false;
        self.paused = false;
        self.synthesizing = false;
        self.selection_pending = false;
        self.active_word = None;
        self.clip = None;
        self.timings.clear();
        self.pending_play = None;
        self.external_queue.clear();
        self.external_reading = false;
        self.read_along = None;
        if let Some(editor) = &mut self.editor {
            editor.clear_highlight();
        }
        unsafe {
            KillTimer(self.hwnd, TIMER_PLAY);
            KillTimer(self.hwnd, TIMER_SPEED);
            if !self.closing {
                SetTimer(self.hwnd, TIMER_IDLE, 30_000, None);
            }
        }
        invalidate(self.canvas);
        self.update_player();
    }

    pub(super) fn toggle(&mut self) -> Result<()> {
        if self.synthesizing {
            self.stop();
            return Ok(());
        }
        if (self.playing || self.external_reading) && !self.paused {
            if let Some(player) = &self.player {
                player.pause()?;
            }
            self.paused = true;
            unsafe {
                SetTimer(self.hwnd, TIMER_IDLE, 30_000, None);
            }
            self.update_player();
            return Ok(());
        }
        if self.paused
            && let Some(player) = &self.player
        {
            player.resume()?;
            self.paused = false;
            unsafe {
                KillTimer(self.hwnd, TIMER_IDLE);
            }
            self.update_player();
            return Ok(());
        }
        if self.notepad {
            self.parse_draft();
        }
        self.play(self.sentence, self.start_word)
    }

    fn synthesis(&self, text: String, voice: Voice) -> Synthesis {
        let parse = |key: &str, suffix: &str| {
            self.state
                .get(key, format!("+0{suffix}"))
                .trim_end_matches(suffix)
                .parse()
                .unwrap_or(0)
        };
        Synthesis {
            text,
            voice,
            speed: self.speed.min(2.0),
            pitch: parse("pitch", "Hz"),
            volume: parse("volume", "%"),
            cancel: self.cancel.clone(),
        }
    }

    pub(super) fn play(&mut self, index: usize, word: usize) -> Result<()> {
        self.stop();
        let rules = crate::rules::Rules::load(&self.state.root)?;
        let next = self
            .sentences
            .iter()
            .enumerate()
            .skip(index)
            .find_map(|(i, sentence)| {
                let requested = if i == index { word } else { 0 };
                let prepared = speech_from_word(sentence, &self.voice, requested);
                if prepared.text.trim().is_empty() || rules.apply(&prepared.text).trim().is_empty()
                {
                    return None;
                }
                prepared
                    .source_indices
                    .iter()
                    .copied()
                    .find(|source| *source >= requested)
                    .map(|start| (i, start, prepared))
            });
        let Some((index, start, prepared)) = next else {
            self.sentence = self.sentences.len().saturating_sub(1);
            if !self.notepad && self.page + 1 < self.sizes.len() {
                return self.advance();
            }
            self.status("No speakable text remains for the selected voice.");
            return Ok(());
        };
        self.sentence = index;
        self.start_word = start;
        self.spoken_words = prepared.words;
        self.spoken_indices = prepared.source_indices;
        let value = prepared.text;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.playing = true;
        self.synthesizing = true;
        self.paused = false;
        unsafe {
            KillTimer(self.hwnd, TIMER_IDLE);
            SetTimer(self.hwnd, TIMER_PLAY, 40, None);
        }
        self.save_progress()?;
        self.update_player();
        self.highlight(self.start_word);
        let request = self.synthesis(value, self.voice.clone());
        if let Some(clip) = crate::speech::cached(
            &self.state.root,
            &request.text,
            &request.voice,
            request.speed,
            request.pitch,
            request.volume,
        )? {
            self.audio_ready(clip, false)?;
        } else {
            self.status("Preparing speech...");
            self.send(SpeechJob::Speak {
                sequence: self.sequence,
                request,
                preview: false,
            });
        }
        self.prepare_nearby(false);
        Ok(())
    }

    pub(super) fn prepare_nearby(&mut self, complete: bool) {
        if self.notepad || self.doc.is_none() {
            return;
        }
        let stamp = std::fs::metadata(self.state.data.join("rules.json"))
            .and_then(|m| m.modified())
            .ok();
        let signature = format!(
            "{}:{}:{}:{}:{}:{}:{:?}:{}:{}",
            self.generation,
            self.page,
            self.sentence,
            self.voice.engine,
            self.voice.id,
            self.speed,
            stamp,
            self.state.get("pitch", "+0Hz".to_string()),
            self.state.get("volume", "+0%".to_string())
        );
        if !complete && self.prefetch_context.as_ref() == Some(&signature) {
            return;
        }
        self.prefetch_context = Some(signature.clone());
        let window = worker::page_window(self.page, self.sizes.len());
        self.speech_pages.retain(|page, _| window.contains(page));
        if let Some(surface) = self.surfaces.get(&self.page) {
            self.speech_pages.insert(self.page, surface.content.clone());
        }
        let requests =
            nearby_speech_plan(&self.speech_pages, self.page, self.sentence, &self.voice)
                .into_iter()
                .map(|text| self.synthesis(text, self.voice.clone()))
                .collect();
        self.send(SpeechJob::Prepare {
            context: signature,
            requests,
        });
        if !complete && let Some(pdf) = &self.pdf {
            let _ = pdf.sender.send(PdfJob::TextWindow {
                generation: self.generation,
                center: self.page,
            });
        }
    }

    pub(super) fn read_external(
        &mut self,
        selection: &crate::selection::SelectedText,
    ) -> Result<()> {
        let text = selection.text.as_str();
        let rules = crate::rules::Rules::load(&self.state.root)?;
        let queue = external_speech_queue(text, &self.voice, &rules);
        let display = queue.front().cloned();
        self.stop();
        self.prefetch_context = None;
        self.send(SpeechJob::Prepare {
            context: String::new(),
            requests: vec![],
        });
        self.external_queue = queue;
        self.next_external()?;
        if self.external_reading
            && let Some(display) = display
        {
            match read_along::ReadAlong::new(
                self.hwnd,
                self.font,
                self.dark,
                &display,
                selection.rtf.as_deref(),
                self.speed,
            ) {
                Ok(window) => {
                    self.spoken_words = window.words();
                    self.read_along = Some(window);
                }
                Err(error) => {
                    self.stop();
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn next_external(&mut self) -> Result<()> {
        let mut queue = std::mem::take(&mut self.external_queue);
        let Some(text) = queue.pop_front() else {
            self.stop();
            self.status("Finished reading selected text.");
            return Ok(());
        };
        self.preview(text, self.voice.clone())?;
        self.external_queue = queue;
        self.external_reading = true;
        self.update_player();
        Ok(())
    }

    pub(super) fn preview(&mut self, text: String, voice: Voice) -> Result<()> {
        self.preview_speed = self.speed.min(2.0);
        self.stop();
        unsafe {
            KillTimer(self.hwnd, TIMER_IDLE);
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.synthesizing = true;
        self.update_player();
        self.send(SpeechJob::Speak {
            sequence: self.sequence,
            request: self.synthesis(text, voice),
            preview: true,
        });
        Ok(())
    }

    pub(super) fn audio_ready(&mut self, mut clip: AudioClip, preview: bool) -> Result<()> {
        self.synthesizing = false;
        if clip.path.is_empty() {
            if self.external_reading {
                self.next_external()?;
            } else if !preview {
                self.advance()?;
            }
            return Ok(());
        }
        if self.player.is_none() {
            self.player = Some(Player::new()?);
        }
        let mut position = 0.0;
        if !preview || self.external_reading {
            let duration = if clip.duration_ms > 0.0 {
                clip.duration_ms
            } else {
                clip.word_boundaries
                    .last()
                    .map_or(1000.0, |b| b.offset_ms + b.duration_ms)
            };
            clip.duration_ms = duration;
            self.timings = text::align(&self.spoken_words, &clip.word_boundaries, duration);
            if !self.external_reading {
                let start = self
                    .spoken_indices
                    .iter()
                    .position(|i| *i >= self.start_word)
                    .unwrap_or(0);
                position = playback_start(&self.timings, start);
            } else if let Some(window) = &self.read_along {
                position = playback_start(&self.timings, window.active_word());
                window.ready();
            }
            self.status(&format!("Reading with {}", self.voice.name));
        }
        self.player.as_ref().unwrap().play_file_at(
            std::path::Path::new(&clip.path),
            clip.playback_rate
                * if self.external_reading {
                    self.speed / self.preview_speed
                } else if self.speed > 2.0 {
                    self.speed / 2.0
                } else {
                    1.0
                },
            position,
        )?;
        if !preview || self.external_reading {
            self.clip = Some(clip);
        }
        if preview {
            self.send(SpeechJob::Unload);
        }
        unsafe {
            SetTimer(self.hwnd, TIMER_PLAY, 40, None);
        }
        self.update_player();
        Ok(())
    }

    pub(super) fn tick(&mut self) -> Result<()> {
        if self.stop_at.is_some_and(|t| Instant::now() >= t) {
            self.stop();
            self.stop_at = None;
            self.status("Sleep timer finished.");
            return Ok(());
        }
        let Some(player) = &self.player else {
            return Ok(());
        };
        if let Some(error) = player.take_error() {
            self.stop();
            anyhow::bail!("{error}");
        }
        if self.paused || self.synthesizing {
            return Ok(());
        }
        if player.take_ended() {
            if self.external_reading {
                self.next_external()?;
            } else if self.playing {
                self.advance()?;
            } else {
                self.stop();
            }
            return Ok(());
        }
        if (!self.playing && !self.external_reading) || !player.ready() {
            return Ok(());
        }
        let duration = player.duration_ms();
        if let Some(clip) = &mut self.clip
            && duration > 0.0
            && (duration - clip.duration_ms).abs() > 25.0
        {
            self.timings = text::align(&self.spoken_words, &clip.word_boundaries, duration);
            clip.duration_ms = duration;
        }
        let position = player.position_ms();
        let word_index = self
            .timings
            .iter()
            .rposition(|t| position >= t.start)
            .unwrap_or(0);
        if self.external_reading {
            if let Some(window) = &mut self.read_along {
                window.highlight(word_index);
            }
            return Ok(());
        }
        let word = self
            .spoken_indices
            .get(word_index)
            .copied()
            .unwrap_or(self.start_word);
        if self.active_word != Some(word) {
            self.highlight(word);
        }
        Ok(())
    }

    fn advance(&mut self) -> Result<()> {
        if self.sentence + 1 < self.sentences.len() {
            return self.play(self.sentence + 1, 0);
        }
        if !self.notepad && self.page + 1 < self.sizes.len() {
            self.go_page(self.page + 1)?;
            if self.sentences.is_empty() {
                self.pending_play = Some((0, 0));
            } else {
                self.play(0, 0)?;
            }
        } else {
            self.stop();
            self.status("Finished reading.");
        }
        Ok(())
    }

    pub(super) fn move_sentence(&mut self, delta: i32) -> Result<()> {
        if self.external_reading {
            if let Some(window) = &mut self.read_along
                && let Some(target) = window.sentence_word(delta)
            {
                window.highlight(target);
                if !self.synthesizing
                    && let Some(player) = &self.player
                {
                    player.seek(playback_start(&self.timings, target))?;
                    player.resume()?;
                    self.paused = false;
                    unsafe {
                        KillTimer(self.hwnd, TIMER_IDLE);
                    }
                }
                self.update_player();
            }
            return Ok(());
        }
        if self.notepad {
            self.parse_draft();
        }
        let index = self.sentence as i64 + delta as i64;
        if index < 0 && !self.notepad && self.page > 0 {
            self.go_page(self.page - 1)?;
            if self.sentences.is_empty() {
                self.pending_play = Some((usize::MAX, 0));
            } else {
                self.play(self.sentences.len() - 1, 0)?;
            }
        } else if index >= self.sentences.len() as i64
            && !self.notepad
            && self.page + 1 < self.sizes.len()
        {
            self.go_page(self.page + 1)?;
            if self.sentences.is_empty() {
                self.pending_play = Some((0, 0));
            } else {
                self.play(0, 0)?;
            }
        } else {
            self.play(
                index
                    .max(0)
                    .min(self.sentences.len().saturating_sub(1) as i64) as usize,
                0,
            )?;
        }
        Ok(())
    }

    pub(super) fn highlight(&mut self, word: usize) {
        self.active_word = Some(word);
        let sentence_on = self.state.get("native_highlight_sentence", true);
        let word_on = self.state.get("native_highlight_word", true);
        let scroll = self.state.get("auto_scroll", true);
        if self.notepad {
            if let (Some(editor), Some(sentence)) =
                (&mut self.editor, self.sentences.get(self.sentence))
            {
                editor.highlight(sentence, word, scroll, sentence_on, word_on);
            }
        } else {
            if scroll
                && let Some(bounds) = self
                    .sentences
                    .get(self.sentence)
                    .and_then(|s| s.words.get(word))
                    .map(|w| w.bounds)
                && let Some(layout) = self.layouts.iter().find(|l| l.index == self.page)
            {
                let factor = layout.width as f64 / self.sizes[self.page].width as f64;
                let y = layout.y + (bounds.y * factor) as i32;
                let h = client(self.canvas).bottom;
                if y - self.scroll_y < self.u(30) || y - self.scroll_y > h - self.u(60) {
                    self.scroll_y = (y - h / 3).max(0);
                    self.update_viewport();
                }
            }
            invalidate(self.canvas);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_start_preserves_audio_lead_in() {
        let timings = [
            WordTiming {
                start: 300.0,
                end: 450.0,
            },
            WordTiming {
                start: 450.0,
                end: 800.0,
            },
        ];
        assert_eq!(playback_start(&timings, 0), 0.0);
        assert_eq!(playback_start(&timings, 1), 450.0);
    }

    #[test]
    fn local_word_jumps_synthesize_exact_suffix_instead_of_seeking_estimates() {
        let sentence = &text::parse_draft("If dynamic updates are not enabled.")[0];
        let local = crate::voices::resolve("kokoro", "af_bella");
        let prepared = speech_from_word(sentence, &local, 1);
        assert_eq!(prepared.text, "dynamic updates are not enabled.");
        assert_eq!(prepared.source_indices, [1, 2, 3, 4, 5]);
        assert_eq!(prepared.words[0].start, sentence.words[1].start);
        let cloud = crate::voices::resolve("cloud", "en-US-BrianNeural");
        assert_eq!(speech_from_word(sentence, &cloud, 1).text, sentence.text());
    }

    #[test]
    fn preparation_prioritizes_next_english_across_skipped_arabic_and_page_edges() {
        let content = |page, text| {
            Arc::new(PageContent {
                index: page,
                sentences: text::parse_draft(text),
                ..Default::default()
            })
        };
        let pages = BTreeMap::from([
            (0, content(0, "Previous page.")),
            (
                1,
                content(
                    1,
                    "Earlier English. Current English. \u{639}\u{631}\u{628}\u{64a}? \u{639}\u{631}\u{628}\u{64a}! Next English.",
                ),
            ),
            (
                2,
                content(2, "\u{639}\u{631}\u{628}\u{64a}. Following page."),
            ),
            (3, content(3, "Second following page.")),
        ]);
        let voice = crate::voices::resolve("cloud", "en-US-BrianNeural");
        let plan = nearby_speech_plan(&pages, 1, 1, &voice);
        assert_eq!(
            plan,
            [
                "Next English.",
                "Following page.",
                "Second following page.",
                "Current English.",
                "Earlier English.",
                "Previous page.",
            ]
        );
        let end = pages[&1].sentences.len() - 1;
        let plan = nearby_speech_plan(&pages, 1, end, &voice);
        assert_eq!(plan[0], "Following page.");
        assert_eq!(plan[1], "Second following page.");
    }

    #[test]
    fn external_selection_keeps_sentence_punctuation_in_one_clip() {
        let root = tempfile::tempdir().unwrap();
        let mut rules = crate::rules::Rules::load(root.path()).unwrap();
        rules.rules.clear();
        let voice = Voice {
            locale: "en-US".into(),
            ..Default::default()
        };
        let paragraph = "First sentence. Next sentence! Does it flow? Yes, it does.";
        let queue = external_speech_queue(paragraph, &voice, &rules);
        assert_eq!(queue, VecDeque::from([paragraph.to_owned()]));
    }

    #[test]
    fn restored_english_voice_skips_arabic_in_continuous_external_speech() {
        let root = tempfile::tempdir().unwrap();
        let mut rules = crate::rules::Rules::load(root.path()).unwrap();
        rules.rules.clear();
        let source =
            "First sentence. \u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} Next sentence!";
        assert_eq!(
            external_speech_queue(
                source,
                &crate::voices::resolve("cloud", "en-US-BrianNeural"),
                &rules
            ),
            VecDeque::from(["First sentence. Next sentence!".to_owned()])
        );
        assert_eq!(
            external_speech_queue(
                source,
                &crate::voices::resolve("cloud", "ar-SA-HamedNeural"),
                &rules
            ),
            VecDeque::from([source.to_owned()])
        );
    }

    #[test]
    fn external_selection_preserves_sentence_rules_once_and_skips_silenced_text() {
        let root = tempfile::tempdir().unwrap();
        let mut rules = crate::rules::Rules::load(root.path()).unwrap();
        rules.rules = vec![
            SpeechRule {
                kind: "regex".into(),
                pattern: "^Skip.*$".into(),
                ..Default::default()
            },
            SpeechRule {
                kind: "regex".into(),
                pattern: "^Again".into(),
                replacement: "Again again".into(),
                ..Default::default()
            },
        ];
        let voice = Voice::default();
        assert_eq!(
            external_speech_queue("Again here. Skip this! Again there?", &voice, &rules),
            VecDeque::from(["Again again here. Again again there?".to_owned()])
        );
        assert!(external_speech_queue("Skip this! Skip that.", &voice, &rules).is_empty());
        assert!(external_speech_queue(" \n\t ", &voice, &rules).is_empty());
    }
}
