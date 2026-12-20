use anyhow::{Context, Result};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler, Uri},
    Media::{
        Core::MediaSource,
        Playback::{MediaPlayer, MediaPlayerAudioCategory},
    },
};

pub struct Player {
    inner: MediaPlayer,
    ended: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    ended_token: i64,
    error_token: i64,
    opened_token: i64,
    ready: Arc<AtomicBool>,
    requested_play: Arc<AtomicBool>,
    pending_start: Arc<Mutex<Option<(f64, f64)>>>,
}

impl Player {
    pub fn new() -> Result<Self> {
        let inner = MediaPlayer::new()?;
        inner.SetAudioCategory(MediaPlayerAudioCategory::Speech)?;
        inner.SetVolume(1.0)?;
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        let ended_token = inner.MediaEnded(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::Release);
            Ok(())
        }))?;
        let error = Arc::new(Mutex::new(None));
        let dest = error.clone();
        let error_token = inner.MediaFailed(&TypedEventHandler::new(
            move |_,
                  args: windows::core::Ref<
                '_,
                windows::Media::Playback::MediaPlayerFailedEventArgs,
            >| {
                let message = args
                    .as_ref()
                    .and_then(|a| a.ErrorMessage().ok())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "Audio playback failed".into());
                if let Ok(mut guard) = dest.lock() {
                    *guard = Some(message);
                }
                Ok(())
            },
        ))?;
        let ready = Arc::new(AtomicBool::new(false));
        let requested_play = Arc::new(AtomicBool::new(false));
        let pending_start = Arc::new(Mutex::new(None::<(f64, f64)>));
        let (opened_ready, opened_play, opened_start, opened_error, output) = (
            ready.clone(),
            requested_play.clone(),
            pending_start.clone(),
            error.clone(),
            inner.clone(),
        );
        let opened_token = inner.MediaOpened(&TypedEventHandler::new(move |_, _| {
            let command = opened_start.lock().ok().and_then(|mut value| value.take());
            if let Some((position, rate)) = command {
                let result = (|| -> windows::core::Result<()> {
                    let session = output.PlaybackSession()?;
                    session.SetPlaybackRate(rate)?;
                    if position > 0.0 {
                        let duration = session.NaturalDuration()?.Duration as f64 / 10_000.0;
                        let position = if duration > 0.0 {
                            position.min((duration - 1.0).max(0.0))
                        } else {
                            position
                        };
                        session.SetPosition(TimeSpan {
                            Duration: (position * 10_000.0) as i64,
                        })?;
                    }
                    opened_ready.store(true, Ordering::Release);
                    if opened_play.load(Ordering::Acquire) {
                        output.Play()?;
                    }
                    Ok(())
                })();
                if let Err(error) = result
                    && let Ok(mut destination) = opened_error.lock()
                {
                    *destination = Some(error.to_string());
                }
            }
            Ok(())
        }))?;
        Ok(Self {
            inner,
            ended,
            error,
            ended_token,
            error_token,
            opened_token,
            ready,
            requested_play,
            pending_start,
        })
    }

    pub fn play_file(&self, path: &Path, rate: f64) -> Result<()> {
        self.play_file_at(path, rate, 0.0)
    }

    pub fn play_file_at(&self, path: &Path, rate: f64, position_ms: f64) -> Result<()> {
        self.ready.store(false, Ordering::Release);
        self.requested_play.store(true, Ordering::Release);
        self.ended.store(false, Ordering::Release);
        if let Ok(mut error) = self.error.lock() {
            *error = None;
        }
        let uri = url::Url::from_file_path(path)
            .map_err(|_| anyhow::anyhow!("Invalid audio path: {}", path.display()))?;
        let source = MediaSource::CreateFromUri(&Uri::CreateUri(&windows::core::HSTRING::from(
            uri.as_str(),
        ))?)?;
        *self.pending_start.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((position_ms.max(0.0), rate));
        self.inner.Pause()?;
        self.inner.SetSource(&source)?;
        Ok(())
    }

    pub fn pause(&self) -> Result<()> {
        self.requested_play.store(false, Ordering::Release);
        self.inner.Pause().context("Pausing audio")
    }
    pub fn set_rate(&self, rate: f64) -> Result<()> {
        let mut pending = self.pending_start.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, pending_rate)) = pending.as_mut() {
            *pending_rate = rate;
            Ok(())
        } else {
            self.inner
                .PlaybackSession()?
                .SetPlaybackRate(rate)
                .context("Changing audio speed")
        }
    }
    pub fn seek(&self, position_ms: f64) -> Result<()> {
        self.inner
            .PlaybackSession()?
            .SetPosition(TimeSpan {
                Duration: (position_ms.max(0.0) * 10_000.0) as i64,
            })
            .context("Seeking audio")
    }
    pub fn resume(&self) -> Result<()> {
        self.requested_play.store(true, Ordering::Release);
        if self.ready.load(Ordering::Acquire) {
            self.inner.Play().context("Resuming audio")
        } else {
            Ok(())
        }
    }
    pub fn stop(&self) {
        self.requested_play.store(false, Ordering::Release);
        self.ready.store(false, Ordering::Release);
        *self.pending_start.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.inner.Pause();
        let _ = self
            .inner
            .SetSource(None::<&windows::Media::Playback::IMediaPlaybackSource>);
        self.ended.store(false, Ordering::Release);
    }
    pub fn position_ms(&self) -> f64 {
        self.inner
            .PlaybackSession()
            .and_then(|s| s.Position())
            .map_or(0.0, |t| t.Duration as f64 / 10_000.0)
    }
    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    pub fn duration_ms(&self) -> f64 {
        self.inner
            .PlaybackSession()
            .and_then(|s| s.NaturalDuration())
            .map_or(0.0, |t| t.Duration as f64 / 10_000.0)
    }
    pub fn take_ended(&self) -> bool {
        self.ended.swap(false, Ordering::AcqRel)
    }
    pub fn take_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|mut e| e.take())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
        let _ = self.inner.RemoveMediaEnded(self.ended_token);
        let _ = self.inner.RemoveMediaFailed(self.error_token);
        let _ = self.inner.RemoveMediaOpened(self.opened_token);
        let _ = self.inner.Close();
    }
}
