use crate::{
    models::*,
    pdf::{PageImage, PageSize, PdfBook},
    speech::SpeechService,
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const WORK_READY: u32 = WM_APP + 1;

pub enum Event {
    Opened {
        generation: u64,
        path: PathBuf,
        sizes: Vec<PageSize>,
        contents: Vec<TocEntry>,
    },
    Page {
        generation: u64,
        revision: u64,
        content: Arc<PageContent>,
        image: PageImage,
    },
    TextWindow {
        generation: u64,
        center: usize,
        pages: Vec<Arc<PageContent>>,
    },
    Preparation {
        context: String,
        ready: usize,
        total: usize,
    },
    Selection {
        sequence: u64,
        result: std::result::Result<crate::selection::SelectedText, String>,
    },
    Voices(Vec<Voice>),
    Models(std::collections::HashSet<String>),
    Audio {
        sequence: u64,
        preview: bool,
        clip: AudioClip,
    },
    ModelProgress(f64, String),
    ModelChanged,
    CacheCleared,
    Error {
        operation: &'static str,
        sequence: Option<u64>,
        message: String,
    },
}

#[derive(Clone)]
pub struct Events {
    hwnd: usize,
    sender: Sender<Event>,
}

impl Events {
    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as HWND, WORK_READY, 0, 0);
            }
        }
    }
    fn error(&self, operation: &'static str, sequence: Option<u64>, error: impl std::fmt::Display) {
        self.send(Event::Error {
            operation,
            sequence,
            message: error.to_string(),
        });
    }
}

pub fn events(hwnd: HWND) -> (Events, Receiver<Event>) {
    let (sender, receiver) = mpsc::channel();
    (
        Events {
            hwnd: hwnd as usize,
            sender,
        },
        receiver,
    )
}

pub enum PdfJob {
    Open(u64, PathBuf),
    Render {
        generation: u64,
        revision: u64,
        index: usize,
        width: i32,
        dark: bool,
    },
    Close,
    TextWindow {
        generation: u64,
        center: usize,
    },
}

pub struct PdfWorker {
    pub sender: Sender<PdfJob>,
    pub generation: Arc<AtomicU64>,
    pub revision: Arc<AtomicU64>,
}

impl PdfWorker {
    pub fn start(events: Events) -> Self {
        let (sender, receiver) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let revision = Arc::new(AtomicU64::new(0));
        let (active, render) = (generation.clone(), revision.clone());
        thread::Builder::new()
            .name("PDF".into())
            .spawn(move || {
                let mut book: Option<PdfBook> = None;
                while let Ok(job) = receiver.recv() {
                    match job {
                        PdfJob::Open(g, path) => {
                            if active.load(Ordering::Acquire) != g {
                                continue;
                            }
                            match PdfBook::open(&path) {
                                Ok(opened) => {
                                    events.send(Event::Opened {
                                        generation: g,
                                        path,
                                        sizes: opened.sizes.clone(),
                                        contents: opened.contents.clone(),
                                    });
                                    book = Some(opened);
                                }
                                Err(e) => {
                                    events.error("Opening PDF", None, e);
                                }
                            }
                        }
                        PdfJob::Render {
                            generation: g,
                            revision: r,
                            index,
                            width,
                            dark,
                        } => {
                            if active.load(Ordering::Acquire) != g
                                || render.load(Ordering::Acquire) != r
                            {
                                continue;
                            }
                            if let Some(book) = book.as_mut() {
                                let result = book.content(index).and_then(|content| {
                                    Ok((content, book.render(index, width, dark)?))
                                });
                                if active.load(Ordering::Acquire) != g
                                    || render.load(Ordering::Acquire) != r
                                {
                                    continue;
                                }
                                match result {
                                    Ok((content, image)) => events.send(Event::Page {
                                        generation: g,
                                        revision: r,
                                        content,
                                        image,
                                    }),
                                    Err(e) => events.error("Rendering PDF", None, e),
                                }
                            }
                        }
                        PdfJob::Close => book = None,
                        PdfJob::TextWindow {
                            generation: g,
                            center,
                        } => {
                            if active.load(Ordering::Acquire) != g {
                                continue;
                            }
                            if let Some(book) = book.as_mut() {
                                let mut pages = Vec::new();
                                for index in page_window(center, book.sizes.len()) {
                                    if active.load(Ordering::Acquire) != g {
                                        break;
                                    }
                                    if let Ok(content) = book.content(index) {
                                        pages.push(content);
                                    }
                                }
                                events.send(Event::TextWindow {
                                    generation: g,
                                    center,
                                    pages,
                                });
                            }
                        }
                    }
                }
            })
            .expect("Creating PDF worker");
        Self {
            sender,
            generation,
            revision,
        }
    }
}

#[derive(Clone)]
pub struct Synthesis {
    pub text: String,
    pub voice: Voice,
    pub speed: f64,
    pub pitch: i32,
    pub volume: i32,
    pub cancel: Arc<AtomicBool>,
}

pub enum SpeechJob {
    Voices(bool),
    Speak {
        sequence: u64,
        request: Synthesis,
        preview: bool,
    },
    Prefetch(Synthesis),
    Prepare {
        context: String,
        requests: Vec<Synthesis>,
    },
    Install(Voice, Arc<AtomicBool>),
    Delete(Voice),
    DeleteAll,
    Clear(Option<PathBuf>),
    Prune,
    Unload,
}

pub fn page_window(center: usize, count: usize) -> Vec<usize> {
    if center >= count {
        return Vec::new();
    }
    let mut pages = vec![center];
    if center > 0 {
        pages.push(center - 1);
    }
    pages.extend((center + 1)..count.min(center.saturating_add(3)));
    pages
}

pub struct SpeechWorker {
    sender: Sender<SpeechJob>,
    active: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl SpeechWorker {
    pub fn send(&self, job: SpeechJob) -> anyhow::Result<()> {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(
            job,
            SpeechJob::Prefetch(_) | SpeechJob::Prepare { .. } | SpeechJob::Prune
        ) && let Some(cancel) = &*active
        {
            cancel.store(true, Ordering::Release);
        }
        self.sender
            .send(job)
            .map_err(|_| anyhow::anyhow!("The speech worker has stopped"))
    }
}

impl Drop for SpeechWorker {
    fn drop(&mut self) {
        if let Some(cancel) = &*self.active.lock().unwrap_or_else(|e| e.into_inner()) {
            cancel.store(true, Ordering::Release);
        }
    }
}

pub fn speech_worker(root: PathBuf, events: Events) -> SpeechWorker {
    let (sender, receiver) = mpsc::channel();
    let active = Arc::new(Mutex::new(None::<Arc<AtomicBool>>));
    let control = active.clone();
    thread::Builder::new()
        .name("Speech".into())
        .spawn(move || {
            let mut speech = match SpeechService::new(&root) {
                Ok(s) => s,
                Err(e) => {
                    events.error("Starting speech engine", None, e);
                    return;
                }
            };
            let mut pending = VecDeque::<Synthesis>::new();
            let mut context = String::new();
            let (mut ready, mut total) = (0, 0);
            let mut unload_when_idle = false;
            loop {
                if pending.is_empty() && unload_when_idle {
                    speech.unload();
                    unload_when_idle = false;
                }
                let job = if pending.is_empty() {
                    match receiver.recv() {
                        Ok(job) => job,
                        Err(_) => break,
                    }
                } else {
                    let mut guard = control.lock().unwrap_or_else(|e| e.into_inner());
                    match receiver.try_recv() {
                        Ok(job) => job,
                        Err(mpsc::TryRecvError::Disconnected) => break,
                        Err(mpsc::TryRecvError::Empty) => {
                            let mut request = pending.pop_front().unwrap();
                            request.cancel = Arc::new(AtomicBool::new(false));
                            *guard = Some(request.cancel.clone());
                            SpeechJob::Prefetch(request)
                        }
                    }
                };
                match job {
                    SpeechJob::Prepare {
                        context: key,
                        requests,
                    } => {
                        context = key;
                        pending = requests.into();
                        ready = 0;
                        total = pending.len();
                        events.send(Event::Preparation {
                            context: context.clone(),
                            ready,
                            total,
                        });
                    }
                    SpeechJob::Voices(refresh) => match speech.voices(refresh) {
                        Ok(voices) => {
                            let installed = voices
                                .iter()
                                .filter(|v| v.engine != "cloud" && speech.model_installed(v))
                                .map(|v| format!("{}|{}", v.engine, v.id))
                                .collect();
                            events.send(Event::Voices(voices));
                            events.send(Event::Models(installed));
                        }
                        Err(e) => events.error("Loading voices", None, e),
                    },
                    SpeechJob::Speak {
                        sequence,
                        request,
                        preview,
                    } => {
                        unload_when_idle = false;
                        if request.cancel.load(Ordering::Acquire) {
                            continue;
                        }
                        let synthesize = if preview {
                            SpeechService::synthesize_raw
                        } else {
                            SpeechService::synthesize
                        };
                        match synthesize(
                            &mut speech,
                            &request.text,
                            &request.voice,
                            request.speed,
                            request.pitch,
                            request.volume,
                            &request.cancel,
                        ) {
                            Ok(clip) if !request.cancel.load(Ordering::Acquire) => {
                                events.send(Event::Audio {
                                    sequence,
                                    preview,
                                    clip,
                                })
                            }
                            Err(e) if !request.cancel.load(Ordering::Acquire) => {
                                events.error("Preparing speech", Some(sequence), e)
                            }
                            _ => {}
                        }
                    }
                    SpeechJob::Prefetch(request) => {
                        if request.cancel.load(Ordering::Acquire) {
                            pending.push_front(request);
                        } else {
                            let result = speech.synthesize(
                                &request.text,
                                &request.voice,
                                request.speed,
                                request.pitch,
                                request.volume,
                                &request.cancel,
                            );
                            if request.cancel.load(Ordering::Acquire) {
                                pending.push_front(request);
                            } else {
                                if result.is_ok() {
                                    ready += 1;
                                }
                                events.send(Event::Preparation {
                                    context: context.clone(),
                                    ready,
                                    total,
                                });
                            }
                        }
                    }
                    SpeechJob::Install(voice, cancel) => {
                        pending.clear();
                        let result = speech.install_model(
                            &voice,
                            &mut |p, text| events.send(Event::ModelProgress(p, text)),
                            &cancel,
                        );
                        match result {
                            Ok(()) => events.send(Event::ModelChanged),
                            Err(e) if !cancel.load(Ordering::Acquire) => {
                                events.error("Installing model", None, e)
                            }
                            _ => {}
                        }
                    }
                    SpeechJob::Delete(voice) => {
                        pending.clear();
                        match speech.delete_model(&voice) {
                            Ok(()) => events.send(Event::ModelChanged),
                            Err(e) => events.error("Deleting model", None, e),
                        }
                    }
                    SpeechJob::DeleteAll => {
                        pending.clear();
                        let mut seen = std::collections::HashSet::new();
                        for voice in crate::voices::local() {
                            let key = if voice.engine == "kokoro" {
                                "kokoro".to_string()
                            } else {
                                voice.id.clone()
                            };
                            if seen.insert(key)
                                && let Err(e) = speech.delete_model(&voice)
                            {
                                events.error("Deleting model", None, e);
                            }
                        }
                        events.send(Event::ModelChanged);
                    }
                    SpeechJob::Clear(keep) => match speech.clear_cache(keep.as_deref()) {
                        Ok(()) => {
                            pending.clear();
                            events.send(Event::CacheCleared);
                        }
                        Err(e) => events.error("Clearing audio cache", None, e),
                    },
                    SpeechJob::Unload => {
                        unload_when_idle = true;
                    }
                    SpeechJob::Prune => {
                        if let Err(e) = speech.prune() {
                            events.error("Pruning audio cache", None, e);
                        }
                    }
                }
            }
        })
        .expect("Creating speech worker");
    SpeechWorker { sender, active }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extending_background_plan_does_not_restart_audio_already_preparing() {
        let (sender, _receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = SpeechWorker {
            sender,
            active: Arc::new(Mutex::new(Some(cancel.clone()))),
        };
        worker
            .send(SpeechJob::Prepare {
                context: "next".into(),
                requests: vec![],
            })
            .unwrap();
        assert!(!cancel.load(Ordering::Acquire));
        worker
            .send(SpeechJob::Speak {
                sequence: 1,
                preview: false,
                request: Synthesis {
                    text: "Read this now.".into(),
                    voice: Voice::default(),
                    speed: 1.0,
                    pitch: 0,
                    volume: 0,
                    cancel: Arc::new(AtomicBool::new(false)),
                },
            })
            .unwrap();
        assert!(cancel.load(Ordering::Acquire));
    }

    #[test]
    fn preparation_window_is_current_previous_and_two_following_pages() {
        assert_eq!(page_window(5, 20), vec![5, 4, 6, 7]);
        assert_eq!(page_window(0, 20), vec![0, 1, 2]);
        assert_eq!(page_window(19, 20), vec![19, 18]);
        assert!(page_window(0, 0).is_empty());
    }
}
