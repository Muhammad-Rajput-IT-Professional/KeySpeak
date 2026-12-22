use crate::{
    models::{AudioClip, Voice, WordBoundary},
    rules::{atomic_write, atomic_write_with},
    speech::{check_cancel, chunk},
    voices,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[cfg(test)]
pub(crate) static NATIVE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) struct ModelStore {
    native: PathBuf,
    legacy: Option<PathBuf>,
}

impl ModelStore {
    pub fn new(root: &Path) -> Result<Self> {
        let native = root.join("data").join("models").join("native");
        for path in [
            root.join("data"),
            root.join("data").join("models"),
            native.clone(),
        ] {
            reject_link(&path)?;
            fs::create_dir_all(&path)?;
        }
        let legacy = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| {
                p.join("Speakaloud")
                    .join("data")
                    .join("models")
                    .join("native")
            });
        Ok(Self { native, legacy })
    }

    fn check_writable_root(&self) -> Result<()> {
        for path in self.native.ancestors().take(3) {
            reject_link(path)?;
            ensure!(
                path.is_dir(),
                "Model storage directory is missing: {}",
                path.display()
            );
        }
        Ok(())
    }

    pub fn directory(&self, voice: &Voice) -> Result<PathBuf> {
        let bundle = voices::bundle(voice)?;
        let path = self.native.join(&bundle);
        if validate_model(&path, voice).is_ok() {
            return Ok(path);
        }
        if let Some(legacy) = &self.legacy {
            let path = legacy.join(&bundle);
            if validate_model(&path, voice).is_ok() {
                return Ok(path);
            }
        }
        bail!("Download this voice in Voices & Audio first.")
    }

    pub fn installed(&self, voice: &Voice) -> bool {
        voice.engine == "cloud" || self.directory(voice).is_ok()
    }

    pub fn install(
        &self,
        voice: &Voice,
        progress: &mut dyn FnMut(f64, String),
        cancel: &AtomicBool,
    ) -> Result<()> {
        check_cancel(cancel)?;
        if voice.engine == "cloud" || self.installed(voice) {
            progress(100.0, "Already installed".into());
            return Ok(());
        }
        let bundle = voices::bundle(voice)?;
        self.check_writable_root()?;
        let staging = self
            .native
            .join(format!(".install-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&staging)?;
        let cleanup = RemoveDirectory(staging.clone());
        let archive = staging.join("download.tar.bz2");
        progress(0.0, format!("Downloading {bundle}"));
        let response = ureq::AgentBuilder::new()
            .tls_connector(std::sync::Arc::new(native_tls::TlsConnector::new()?))
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(30)).timeout_write(Duration::from_secs(30)).build()
            .get(&format!("https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/{bundle}.tar.bz2")).call()?;
        let length = response
            .header("Content-Length")
            .map(str::parse::<u64>)
            .transpose()?;
        const DOWNLOAD_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
        ensure!(
            length.is_none_or(|n| n <= DOWNLOAD_LIMIT),
            "Model archive exceeds safety limit"
        );
        let mut input = response.into_reader();
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&archive)?;
        let mut buffer = vec![0; 128 * 1024];
        let mut received = 0u64;
        loop {
            check_cancel(cancel)?;
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            received += n as u64;
            ensure!(
                received <= DOWNLOAD_LIMIT,
                "Model archive exceeds safety limit"
            );
            output.write_all(&buffer[..n])?;
            progress(
                length
                    .filter(|n| *n > 0)
                    .map_or(0.0, |n| received as f64 * 90.0 / n as f64),
                format!("Downloading {bundle}: {} MiB", received / 1_048_576),
            );
        }
        output.sync_all()?;
        drop(output);
        ensure!(
            length.is_none_or(|n| n == received),
            "Incomplete model download"
        );
        check_cancel(cancel)?;
        progress(90.0, "Extracting and validating model".into());
        let input = bzip2::read::BzDecoder::new(File::open(&archive)?);
        extract_archive(input, &staging, &bundle, cancel)?;
        let extracted = staging.join(&bundle);
        validate_files(&extracted, voice)?;
        check_cancel(cancel)?;
        atomic_write(&extracted.join(".ready"), bundle.as_bytes())?;
        let destination = self.native.join(&bundle);
        reject_link(&destination)?;
        // Never replace a complete model installed by another service instance.
        if validate_model(&destination, voice).is_ok() {
            progress(100.0, "Installed".into());
            return Ok(());
        }
        let previous = self
            .native
            .join(format!(".previous-{}", uuid::Uuid::new_v4().simple()));
        let had_previous = destination.exists();
        if had_previous {
            check_tree(&destination)?;
            fs::rename(&destination, &previous)
                .with_context(|| format!("Moving previous model {}", destination.display()))?;
        }
        if let Err(error) = fs::rename(&extracted, &destination) {
            if had_previous {
                let _ = fs::rename(&previous, &destination);
            }
            return Err(error)
                .with_context(|| format!("Installing model into {}", destination.display()));
        }
        if had_previous {
            fs::remove_dir_all(&previous).context("Removing superseded model")?;
        }
        drop(cleanup);
        progress(100.0, "Installed".into());
        Ok(())
    }

    /// Only this application's writable model copy is deleted. Imported native
    /// models in LOCALAPPDATA remain read-only, even when selected for playback.
    pub fn delete(&self, voice: &Voice) -> Result<()> {
        if voice.engine == "cloud" {
            return Ok(());
        }
        let path = self.native.join(voices::bundle(voice)?);
        self.check_writable_root()?;
        if path.exists() {
            check_tree(&path)?;
            fs::remove_dir_all(path)?;
        }
        Ok(())
    }
}

pub(crate) fn reject_link(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    metadata.file_attributes() & 0x400 == 0,
                    "Refusing reparse point: {}",
                    path.display()
                );
            }
            ensure!(
                !metadata.file_type().is_symlink(),
                "Refusing symbolic link: {}",
                path.display()
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn check_tree(path: &Path) -> Result<()> {
    reject_link(path)?;
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            check_tree(&entry?.path())?;
        }
    }
    Ok(())
}

fn validate_model(path: &Path, voice: &Voice) -> Result<()> {
    reject_link(path)?;
    reject_link(&path.join(".ready"))?;
    ensure!(path.join(".ready").is_file(), "Model is not ready");
    validate_files(path, voice)
}

fn validate_files(path: &Path, voice: &Voice) -> Result<()> {
    let model = if voice.engine == "kokoro" {
        "model.onnx".into()
    } else {
        format!("{}.onnx", voice.id)
    };
    let mut files = vec![
        model,
        "tokens.txt".into(),
        PathBuf::from("espeak-ng-data")
            .join("phontab")
            .to_string_lossy()
            .into_owned(),
        PathBuf::from("espeak-ng-data")
            .join("phonindex")
            .to_string_lossy()
            .into_owned(),
        PathBuf::from("espeak-ng-data")
            .join("phondata")
            .to_string_lossy()
            .into_owned(),
    ];
    if voice.engine == "kokoro" {
        files.extend(
            ["voices.bin", "lexicon-us-en.txt", "lexicon-gb-en.txt"]
                .into_iter()
                .map(str::to_owned),
        );
        let size = fs::metadata(path.join("voices.bin"))?.len();
        ensure!(
            voice.speaker >= 0 && size >= (voice.speaker as u64 + 1) * 510 * 256 * 4,
            "This Kokoro speaker needs an updated model download"
        );
    }
    for file in files {
        let path = path.join(file);
        reject_link(&path)?;
        if let Some(parent) = path.parent() {
            reject_link(parent)?;
        }
        let metadata = fs::metadata(&path)
            .with_context(|| format!("Missing model file {}", path.display()))?;
        ensure!(
            metadata.is_file() && metadata.len() > 0,
            "Empty model file: {}",
            path.display()
        );
    }
    let data = path.join("espeak-ng-data");
    reject_link(&data)?;
    ensure!(data.is_dir(), "Model archive is missing pronunciation data");
    Ok(())
}

struct RemoveDirectory(PathBuf);
impl Drop for RemoveDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn archive_path(name: &str, bundle: &str) -> Result<PathBuf> {
    ensure!(
        !name.starts_with(['/', '\\']),
        "Absolute model archive path"
    );
    let mut result = PathBuf::new();
    for component in name.split(['/', '\\']) {
        if component.is_empty() || component == "." {
            continue;
        }
        ensure!(
            component != ".."
                && !component.chars().any(|c| c < ' ' || ":<>\"|?*".contains(c))
                && !component.ends_with(['.', ' ']),
            "Invalid model archive path"
        );
        let stem = component
            .split('.')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        ensure!(
            !matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) && !(stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit()),
            "Reserved model archive path"
        );
        result.push(component);
    }
    ensure!(
        result
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == bundle),
        "Model archive is outside its bundle"
    );
    ensure!(
        result.file_name().is_none_or(|n| n != ".ready"),
        "Model archive contains a readiness marker"
    );
    Ok(result)
}

fn extract_archive(
    input: impl Read,
    staging: &Path,
    bundle: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut archive = tar::Archive::new(input);
    let mut total = 0u64;
    let mut count = 0usize;
    for entry in archive.entries()? {
        check_cancel(cancel)?;
        let mut entry = entry?;
        count += 1;
        ensure!(count <= 100_000, "Too many files in model archive");
        let name = std::str::from_utf8(&entry.path_bytes())?.to_owned();
        let relative = archive_path(&name, bundle)?;
        let destination = staging.join(relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&destination)
                .with_context(|| format!("Creating model directory {}", destination.display()))?;
        } else if kind.is_file() {
            let size = entry.size();
            total = total
                .checked_add(size)
                .context("Model archive size overflow")?;
            ensure!(
                size <= 2 * 1024 * 1024 * 1024 && total <= 8 * 1024 * 1024 * 1024,
                "Expanded model archive exceeds safety limit"
            );
            fs::create_dir_all(destination.parent().context("Invalid archive entry")?)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)
                .with_context(|| format!("Extracting model file {}", destination.display()))?;
            let mut copied = 0u64;
            let mut buffer = [0; 128 * 1024];
            loop {
                check_cancel(cancel)?;
                let n = entry.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                copied += n as u64;
                ensure!(copied <= size, "Invalid archive entry size");
                file.write_all(&buffer[..n])?;
            }
            ensure!(copied == size, "Truncated model archive entry");
        } else {
            bail!("Model archive contains a link or unsupported entry");
        }
    }
    Ok(())
}

// C layout from sherpa-onnx v1.12.20 c-api.h (Apache-2.0, Xiaomi).
// Pinning the ABI is intentional: new model families change the inline config
// size, so accepting an arbitrary DLL version would be memory-unsafe.
#[repr(C)]
#[derive(Clone, Copy)]
struct VitsConfig {
    model: *const c_char,
    lexicon: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    noise_scale: f32,
    noise_scale_w: f32,
    length_scale: f32,
    dict_dir: *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct MatchaConfig {
    acoustic_model: *const c_char,
    vocoder: *const c_char,
    lexicon: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    noise_scale: f32,
    length_scale: f32,
    dict_dir: *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct KokoroConfig {
    model: *const c_char,
    voices: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    length_scale: f32,
    dict_dir: *const c_char,
    lexicon: *const c_char,
    lang: *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct KittenConfig {
    model: *const c_char,
    voices: *const c_char,
    tokens: *const c_char,
    data_dir: *const c_char,
    length_scale: f32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct ZipvoiceConfig {
    tokens: *const c_char,
    encoder: *const c_char,
    decoder: *const c_char,
    vocoder: *const c_char,
    data_dir: *const c_char,
    lexicon: *const c_char,
    feat_scale: f32,
    t_shift: f32,
    target_rms: f32,
    guidance_scale: f32,
}
#[repr(C)]
struct ModelConfig {
    vits: VitsConfig,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
    matcha: MatchaConfig,
    kokoro: KokoroConfig,
    kitten: KittenConfig,
    zipvoice: ZipvoiceConfig,
}
#[repr(C)]
struct TtsConfig {
    model: ModelConfig,
    rule_fsts: *const c_char,
    max_num_sentences: i32,
    rule_fars: *const c_char,
    silence_scale: f32,
}
#[repr(C)]
struct GeneratedAudio {
    samples: *const f32,
    n: i32,
    sample_rate: i32,
}
type Destroy = unsafe extern "C" fn(*const c_void);
type Generate = unsafe extern "C" fn(
    *const c_void,
    *const c_char,
    i32,
    f32,
    unsafe extern "C" fn(*const f32, i32, *mut c_void) -> i32,
    *mut c_void,
) -> *const GeneratedAudio;
type DestroyAudio = unsafe extern "C" fn(*const GeneratedAudio);

pub(crate) struct Local {
    handle: *const c_void,
    destroy: Destroy,
    generate: Generate,
    destroy_audio: DestroyAudio,
    sample_rate: i32,
    speakers: i32,
    pub key: String,
    _library: libloading::Library,
}

// All model operations require &mut SpeechService. A service may move to its
// worker thread but the sherpa handle is never used concurrently.
unsafe impl Send for Local {}

impl Local {
    pub fn load(directory: &Path, voice: &Voice) -> Result<Self> {
        validate_files(directory, voice)?;
        let runtime = std::env::var_os("SPEAKALOUD_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or(
                std::env::current_exe()?
                    .parent()
                    .context("No executable directory")?
                    .to_owned(),
            );
        let dll = runtime.join("sherpa-onnx-c-api.dll");
        #[cfg(windows)]
        let library: libloading::Library = unsafe {
            libloading::os::windows::Library::load_with_flags(&dll, 0x00000100 | 0x00001000)
        }
        .with_context(|| {
            format!(
                "Load {} and its native dependencies (sherpa-onnx 1.12.20)",
                dll.display()
            )
        })?
        .into();
        #[cfg(not(windows))]
        let library = unsafe { libloading::Library::new(&dll) }?;
        let version = unsafe {
            *library.get::<unsafe extern "C" fn() -> *const c_char>(b"SherpaOnnxGetVersionStr\0")?
        };
        let version_ptr = unsafe { version() };
        ensure!(!version_ptr.is_null(), "sherpa-onnx DLL has no version");
        let version = unsafe { CStr::from_ptr(version_ptr) }.to_str()?;
        ensure!(
            version.trim_start_matches('v') == "1.12.20",
            "Unsupported sherpa-onnx ABI {version}; use the bundled 1.12.20 native DLLs"
        );
        let create = unsafe {
            *library.get::<unsafe extern "C" fn(*const TtsConfig) -> *const c_void>(
                b"SherpaOnnxCreateOfflineTts\0",
            )?
        };
        let destroy = unsafe { *library.get::<Destroy>(b"SherpaOnnxDestroyOfflineTts\0")? };
        let generate = unsafe {
            *library.get::<Generate>(b"SherpaOnnxOfflineTtsGenerateWithCallbackWithArg\0")?
        };
        let destroy_audio = unsafe {
            *library.get::<DestroyAudio>(b"SherpaOnnxDestroyOfflineTtsGeneratedAudio\0")?
        };
        let rate = unsafe {
            *library.get::<unsafe extern "C" fn(*const c_void) -> i32>(
                b"SherpaOnnxOfflineTtsSampleRate\0",
            )?
        };
        let speakers = unsafe {
            *library.get::<unsafe extern "C" fn(*const c_void) -> i32>(
                b"SherpaOnnxOfflineTtsNumSpeakers\0",
            )?
        };
        let mut strings = Vec::<CString>::new();
        let mut string = |value: String| -> Result<*const c_char> {
            strings.push(CString::new(value)?);
            Ok(strings.last().unwrap().as_ptr())
        };
        // Zero is valid for each scalar/pointer in these C POD config structs.
        let mut config: TtsConfig = unsafe { std::mem::zeroed() };
        config.model.provider = string("cpu".into())?;
        config.model.num_threads =
            (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).clamp(1, 4) as i32;
        config.max_num_sentences = 1;
        // Native silence compression deletes quiet phonemes, including opening words.
        config.silence_scale = 1.0;
        let path = |name: &str| native_path(&directory.join(name));
        if voice.engine == "kokoro" {
            // eSpeak voice identifiers differ from BCP-47 locales (notably en-GB and fr-FR).
            let (language, lexicon) = match voice.locale.as_str() {
                "en-GB" => ("en", String::new()),
                "en-US" => ("en-us", String::new()),
                "zh-CN" => (
                    "",
                    format!("{},{}", path("lexicon-us-en.txt"), path("lexicon-zh.txt")),
                ),
                "es-ES" => ("es", String::new()),
                "fr-FR" => ("fr", String::new()),
                "hi-IN" => ("hi", String::new()),
                "it-IT" => ("it", String::new()),
                "ja-JP" => ("ja", String::new()),
                "pt-BR" => ("pt-br", String::new()),
                _ => anyhow::bail!("Unsupported Kokoro language: {}", voice.locale),
            };
            config.model.kokoro = KokoroConfig {
                model: string(path("model.onnx"))?,
                voices: string(path("voices.bin"))?,
                tokens: string(path("tokens.txt"))?,
                data_dir: string(path("espeak-ng-data"))?,
                length_scale: 1.0,
                dict_dir: std::ptr::null(),
                lexicon: string(lexicon)?,
                lang: string(language.into())?,
            };
        } else {
            config.model.vits = VitsConfig {
                model: string(path(&format!("{}.onnx", voice.id)))?,
                lexicon: std::ptr::null(),
                tokens: string(path("tokens.txt"))?,
                data_dir: string(path("espeak-ng-data"))?,
                noise_scale: 0.667,
                noise_scale_w: 0.8,
                length_scale: 1.0,
                dict_dir: std::ptr::null(),
            };
        }
        let handle = unsafe { create(&config) };
        ensure!(
            !handle.is_null(),
            "The local speech model could not be initialized"
        );
        let result = Self {
            handle,
            destroy,
            generate,
            destroy_audio,
            sample_rate: unsafe { rate(handle) },
            speakers: unsafe { speakers(handle) },
            key: load_key(voice),
            _library: library,
        };
        ensure!(
            result.sample_rate > 0 && result.sample_rate <= 384_000,
            "Invalid native speech sample rate"
        );
        Ok(result)
    }

    pub fn synthesize(
        &mut self,
        text: &str,
        voice: &Voice,
        speed: f64,
        path: &Path,
        cancel: &AtomicBool,
    ) -> Result<AudioClip> {
        ensure!(
            voice.speaker >= 0 && voice.speaker < self.speakers,
            "Invalid model speaker ID"
        );
        let rate = self.sample_rate;
        // Keep model phonemes at their natural duration; change listening speed in playback.
        let playback_rate = speed;
        let lead = 300.0 * playback_rate;
        let trail = 250.0 * playback_rate / speed.max(1.0);
        let chunks: Vec<_> = crate::text::parse_draft(text)
            .iter()
            .flat_map(|sentence| chunk(&sentence.text(), 220))
            .collect();
        let mut boundaries = Vec::new();
        let mut sample_count = (rate as f64 * lead / 1000.0) as usize;
        atomic_write_with(path, |file| {
            write_wave_header(file, 0, rate)?;
            write_silence(file, sample_count)?;
            for value in &chunks {
                check_cancel(cancel)?;
                let text = CString::new(value.as_str())?;
                let pointer = unsafe {
                    (self.generate)(
                        self.handle,
                        text.as_ptr(),
                        voice.speaker,
                        1.0,
                        cancelled_callback,
                        cancel as *const AtomicBool as *mut c_void,
                    )
                };
                ensure!(!pointer.is_null(), "Local speech generation failed");
                let audio = NativeAudio {
                    pointer,
                    destroy: self.destroy_audio,
                };
                check_cancel(cancel)?;
                let generated = unsafe { &*audio.pointer };
                ensure!(
                    generated.n > 0
                        && generated.n <= rate * 60 * 10
                        && !generated.samples.is_null()
                        && generated.sample_rate == rate,
                    "Invalid audio returned by native speech model"
                );
                let generated = trim_silent_tail(
                    unsafe { std::slice::from_raw_parts(generated.samples, generated.n as usize) },
                    rate,
                );
                let offset = sample_count as f64 * 1000.0 / rate as f64;
                let duration = generated.len() as f64 * 1000.0 / rate as f64;
                boundaries.extend(
                    estimate_boundaries(value, duration, 0.0, 0.0)
                        .into_iter()
                        .map(|mut word| {
                            word.offset_ms += offset;
                            word
                        }),
                );
                sample_count += generated.len();
                ensure!(
                    sample_count <= rate as usize * 60 * 60,
                    "Local speech exceeds one hour safety limit"
                );
                write_pcm(file, generated)?;
            }
            check_cancel(cancel)?;
            let silence = (rate as f64 * trail / 1000.0) as usize;
            write_silence(file, silence)?;
            sample_count += silence;
            file.rewind()?;
            write_wave_header(file, sample_count, rate)?;
            check_cancel(cancel)
        })?;
        let duration_ms = sample_count as f64 * 1000.0 / rate as f64;
        Ok(AudioClip {
            path: path.to_string_lossy().into_owned(),
            speech_text: text.into(),
            word_boundaries: boundaries,
            duration_ms,
            playback_rate,
        })
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.handle) };
    }
}
struct NativeAudio {
    pointer: *const GeneratedAudio,
    destroy: DestroyAudio,
}
impl Drop for NativeAudio {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.pointer) };
    }
}

unsafe extern "C" fn cancelled_callback(_: *const f32, _: i32, arg: *mut c_void) -> i32 {
    if arg.is_null() {
        return 0;
    }
    let cancel = unsafe { &*(arg as *const AtomicBool) };
    i32::from(!cancel.load(Ordering::Relaxed))
}

pub(crate) fn load_key(voice: &Voice) -> String {
    if voice.engine == "kokoro" {
        format!("kokoro-{}", voice.locale)
    } else {
        voice.id.clone()
    }
}

fn native_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    // Rust canonicalize adds the verbatim prefix. sherpa/espeak append "/file"
    // internally, which Win32 forbids on verbatim paths but accepts normally.
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
    }
}

fn trim_silent_tail(samples: &[f32], rate: i32) -> &[f32] {
    let end = samples
        .iter()
        .rposition(|sample| sample.abs() > 0.00001)
        .map_or(samples.len(), |last| {
            (last + 1 + rate as usize / 10).min(samples.len())
        });
    &samples[..end]
}

fn estimate_boundaries(text: &str, duration: f64, lead: f64, trail: f64) -> Vec<WordBoundary> {
    let words: Vec<_> = text.split_whitespace().collect();
    let weight: usize = words
        .iter()
        .map(|w| w.encode_utf16().count().max(1) + 1)
        .sum();
    let usable = (duration - lead - trail).max(0.0);
    let mut offset = lead.min(duration);
    words
        .into_iter()
        .map(|word| {
            let duration_ms = (word.encode_utf16().count() + 1) as f64 / weight as f64 * usable;
            let result = WordBoundary {
                word: word.into(),
                offset_ms: offset,
                duration_ms,
            };
            offset += duration_ms;
            result
        })
        .collect()
}

fn write_wave_header(output: &mut impl Write, samples: usize, rate: i32) -> Result<()> {
    let size = u32::try_from(samples.checked_mul(2).context("Audio size overflow")?)?;
    ensure!(
        size <= u32::MAX - 36 && rate > 0,
        "Audio exceeds WAV format limits"
    );
    output.write_all(b"RIFF")?;
    output.write_all(&(36 + size).to_le_bytes())?;
    output.write_all(b"WAVEfmt ")?;
    output.write_all(&16u32.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?;
    output.write_all(&(rate as u32).to_le_bytes())?;
    output.write_all(&((rate as u32) * 2).to_le_bytes())?;
    output.write_all(&2u16.to_le_bytes())?;
    output.write_all(&16u16.to_le_bytes())?;
    output.write_all(b"data")?;
    output.write_all(&size.to_le_bytes())?;
    Ok(())
}

fn write_silence(output: &mut impl Write, samples: usize) -> Result<()> {
    let zeros = [0u8; 8192];
    let mut remaining = samples * 2;
    while remaining > 0 {
        let count = remaining.min(zeros.len());
        output.write_all(&zeros[..count])?;
        remaining -= count;
    }
    Ok(())
}

fn write_pcm(output: &mut impl Write, samples: &[f32]) -> Result<()> {
    let mut bytes = [0u8; 8192];
    for samples in samples.chunks(bytes.len() / 2) {
        for (sample, bytes) in samples.iter().zip(bytes.as_chunks_mut::<2>().0) {
            let sample = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            bytes.copy_from_slice(&((sample * 32767.0) as i16).to_le_bytes());
        }
        output.write_all(&bytes[..samples.len() * 2])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_windows_archive_escapes_and_aliases() {
        for name in [
            "/bundle/a",
            "../bundle/a",
            "bundle/../a",
            r"bundle\..\a",
            "C:/bundle/a",
            "bundle/a:stream",
            "bundle/CON.txt",
            "bundle/a.",
            "elsewhere/a",
            "bundle/.ready",
        ] {
            assert!(archive_path(name, "bundle").is_err(), "{name}");
        }
        assert_eq!(
            archive_path("./bundle/espeak-ng-data/en", "bundle").unwrap(),
            PathBuf::from("bundle").join("espeak-ng-data").join("en")
        );
    }

    #[test]
    fn wave_pcm_and_estimated_local_timing() -> Result<()> {
        let mut wave = Vec::new();
        write_wave_header(&mut wave, 4, 24000)?;
        write_pcm(&mut wave, &[-2.0, 0.0, 2.0, f32::NAN])?;
        assert_eq!(&wave[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wave[40..44].try_into()?), 8);
        assert_eq!(i16::from_le_bytes(wave[44..46].try_into()?), -32767);
        assert_eq!(i16::from_le_bytes(wave[48..50].try_into()?), 32767);
        let words = estimate_boundaries("One two.", 1000.0, 300.0, 250.0);
        assert_eq!(words[0].offset_ms, 300.0);
        assert!((words[1].offset_ms + words[1].duration_ms - 750.0).abs() < 0.001);
        Ok(())
    }

    #[test]
    fn streamed_wave_patches_header_and_keeps_chunks_and_silence_in_order() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("speech.wav");
        atomic_write_with(&path, |file| {
            write_wave_header(file, 0, 22050)?;
            write_silence(file, 5)?;
            write_pcm(file, &vec![0.5; 5000])?;
            write_pcm(file, &[-0.5; 3])?;
            write_silence(file, 7)?;
            file.rewind()?;
            write_wave_header(file, 5015, 22050)
        })?;
        let bytes = fs::read(&path)?;
        assert_eq!(bytes.len(), 44 + 5015 * 2);
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into()?) as usize,
            bytes.len() - 8
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into()?), 5015 * 2);
        let samples: Vec<_> = bytes[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(&samples[..5], &[0; 5]);
        assert!(samples[5..5005].iter().all(|&sample| sample == 16383));
        assert_eq!(&samples[5005..5008], &[-16383; 3]);
        assert_eq!(&samples[5008..], &[0; 7]);
        Ok(())
    }

    #[test]
    fn silence_shortening_preserves_quiet_words_and_the_complete_opening() {
        let mut samples = vec![0.0; 150];
        samples.extend_from_slice(&[0.0005; 300]);
        samples.extend_from_slice(&[0.3; 300]);
        samples.extend_from_slice(&[0.0; 300]);
        samples.extend_from_slice(&[0.0002; 300]);
        let speech = samples.clone();
        samples.extend_from_slice(&[0.0; 700]);
        let shortened = trim_silent_tail(&samples, 1000);
        assert_eq!(&shortened[..speech.len()], speech);
        assert_eq!(shortened.len(), speech.len() + 100);
        assert!(trim_silent_tail(&[], 1000).is_empty());
        assert_eq!(trim_silent_tail(&[0.0; 300], 1000), &[0.0; 300]);
    }

    #[test]
    #[ignore = "Uses installed Kokoro/Piper models and bundled native DLLs"]
    fn installed_models_preserve_prefix_and_sentence_boundaries() -> Result<()> {
        let _guard = NATIVE_TEST_LOCK.lock().unwrap();
        let appdata = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?);
        let output = tempfile::tempdir()?;
        for (engine, id, root) in [
            ("kokoro", "am_adam", appdata.join("Speakaloud")),
            ("piper", "en_GB-alan-medium", appdata.join("SpeakaloudRust")),
            ("piper", "en_US-ryan-low", appdata.join("SpeakaloudRust")),
        ] {
            let voice = voices::resolve(engine, id);
            let directory = root
                .join("data")
                .join("models")
                .join("native")
                .join(voices::bundle(&voice)?);
            let mut local = Local::load(&directory, &voice)?;
            let mut reference: Option<usize> = None;
            for speed in [1.0, 0.5, 1.7, 2.0] {
                let clip = local.synthesize(
                    "If dynamic updates are not enabled, records must be loaded manually. The records are listed here.",
                    &voice, speed, &output.path().join(format!("{engine}-{speed}.wav")),
                    &AtomicBool::new(false),
                )?;
                assert_eq!(clip.word_boundaries[0].word, "If");
                assert!(
                    (clip.word_boundaries[0].offset_ms / clip.playback_rate - 300.0).abs() < 0.1
                );
                let bytes = fs::read(&clip.path)?;
                let byte_offset =
                    |ms: f64| 44 + (ms * local.sample_rate as f64 / 1000.0).round() as usize * 2;
                let lead = byte_offset(clip.word_boundaries[0].offset_ms) - 44;
                assert!(bytes[44..44 + lead].iter().all(|sample| *sample == 0));
                let next = clip
                    .word_boundaries
                    .iter()
                    .position(|word| word.word == "The")
                    .unwrap();
                let before = &clip.word_boundaries[next - 1];
                {
                    let pcm = &bytes[44 + lead..byte_offset(clip.word_boundaries[next].offset_ms)];
                    if let Some(reference) = reference {
                        // VITS duration prediction is stochastic even with a fixed speed.
                        let tolerance = if engine == "piper" {
                            reference / 5
                        } else {
                            local.sample_rate as usize / 10
                        };
                        assert!(
                            pcm.len().abs_diff(reference) <= tolerance,
                            "Changing playback speed must retain natural-rate speech: {id}, speed={speed}, bytes={}, reference={reference}",
                            pcm.len()
                        );
                    } else {
                        reference = Some(pcm.len());
                    }
                }
                assert!(
                    (clip.word_boundaries[next].offset_ms - before.offset_ms - before.duration_ms)
                        .abs()
                        < 0.1
                );
                assert!(clip.duration_ms > 1000.0);
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Uses the installed multilingual Kokoro model and native DLLs"]
    fn installed_kokoro_multilingual_speakers_generate_audio() -> Result<()> {
        let _guard = NATIVE_TEST_LOCK.lock().unwrap();
        let directory = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
            .join("Speakaloud")
            .join("data")
            .join("models")
            .join("native")
            .join("kokoro-multi-lang-v1_0");
        let output = tempfile::tempdir()?;
        for (id, text) in [
            ("bf_alice", "This is a British English voice."),
            ("ef_dora", "Hola, este es un ejemplo de voz."),
            ("em_santa", "Hola, este es un ejemplo de voz."),
            ("ff_siwis", "Bonjour, ceci est un exemple de voix."),
            ("hf_alpha", "\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947}"),
            ("if_sara", "Ciao, questo e un esempio di voce."),
            ("jf_alpha", "\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}"),
            ("pf_dora", "Ola, este e um exemplo de voz."),
            (
                "zf_xiaobei",
                "\u{4f60}\u{597d}\u{ff0c}\u{6b22}\u{8fce}\u{4f7f}\u{7528}\u{3002}",
            ),
        ] {
            eprintln!("Checking Kokoro {id}");
            let voice = voices::resolve("kokoro", id);
            let mut local = Local::load(&directory, &voice)?;
            let clip = local
                .synthesize(
                    text,
                    &voice,
                    1.0,
                    &output.path().join(format!("{id}.wav")),
                    &AtomicBool::new(false),
                )
                .with_context(|| format!("Generating {id} ({})", voice.locale))?;
            assert!(clip.duration_ms > 600.0, "{id}");
            assert!(!clip.word_boundaries.is_empty(), "{id}");
        }
        Ok(())
    }

    #[test]
    fn extraction_rejects_links_and_cancellation() -> Result<()> {
        let root = PathBuf::from(format!("model-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&root)?;
        let result = (|| -> Result<()> {
            let mut archive = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_link(&mut header, "bundle/link", "outside")?;
            let data = archive.into_inner()?;
            assert!(extract_archive(&data[..], &root, "bundle", &AtomicBool::new(false)).is_err());
            assert!(extract_archive(&data[..], &root, "bundle", &AtomicBool::new(true)).is_err());
            assert!(!root.join("bundle").exists());
            Ok(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
}
