use crate::models::*;
use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub struct State {
    pub root: PathBuf,
    pub data: PathBuf,
    pub library: Library,
    pub settings: Map<String, Value>,
}

impl State {
    pub fn open(root: PathBuf, legacy: Option<&Path>) -> Result<Self> {
        let data = root.join("data");
        fs::create_dir_all(&data)?;
        fs::create_dir_all(root.join("cache"))?;
        if let Some(legacy) = legacy {
            for name in [
                "library.json",
                "settings.json",
                "rules.json",
                "notepad_draft.json",
            ] {
                let target = data.join(name);
                let source = legacy.join("data").join(name);
                if !target.exists() && source.is_file() {
                    fs::copy(source, target)?;
                }
            }
        }
        Ok(Self {
            library: read_json(&data.join("library.json"))?,
            settings: read_json(&data.join("settings.json"))?,
            root,
            data,
        })
    }

    pub fn default_profile() -> Result<Self> {
        let local =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unavailable")?);
        let isolated = std::env::var_os("SPEAKALOUD_RUST_DATA_DIR")
            .or_else(|| std::env::var_os("SPEAKALOUD_DATA_DIR"));
        let legacy = std::env::var_os("SPEAKALOUD_LEGACY_DIR")
            .map(PathBuf::from)
            .or_else(|| isolated.is_none().then(|| local.join("Speakaloud")));
        Self::open(
            isolated
                .map(PathBuf::from)
                .unwrap_or_else(|| local.join("SpeakaloudRust")),
            legacy.as_deref(),
        )
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str, fallback: T) -> T {
        self.settings
            .get(key)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or(fallback)
    }

    pub fn set(&mut self, key: &str, value: impl Serialize) -> Result<()> {
        self.settings
            .insert(key.into(), serde_json::to_value(value)?);
        atomic_json(&self.data.join("settings.json"), &self.settings)
    }

    pub fn save_library(&self) -> Result<()> {
        atomic_json(&self.data.join("library.json"), &self.library)
    }

    pub fn register(&mut self, path: &Path, pages: usize) -> Result<String> {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let path_string = path
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut id = stem.clone();
        if self
            .library
            .documents
            .get(&id)
            .is_some_and(|d| !d.file_path.eq_ignore_ascii_case(&path_string))
        {
            let hash = hex::encode_upper(Sha256::digest(path_string.to_uppercase().as_bytes()));
            id = format!("{stem}-{}", &hash[..8]);
        }
        let doc = self.library.documents.entry(id.clone()).or_default();
        doc.doc_id = id.clone();
        doc.file_path = path_string;
        doc.filename = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if doc.title.is_empty() {
            doc.title = stem;
        }
        doc.total_pages = pages;
        doc.current_page = doc.current_page.min(pages.saturating_sub(1));
        doc.last_opened = now();
        self.library.last_active_doc_id = Some(id.clone());
        self.save_library()?;
        Ok(id)
    }

    pub fn progress(&mut self, id: &str, page: usize, sentence: usize) -> Result<()> {
        if let Some(doc) = self.library.documents.get_mut(id) {
            doc.current_page = page.min(doc.total_pages.saturating_sub(1));
            doc.current_sentence = sentence;
            doc.progress_percent = if doc.total_pages == 0 {
                0.0
            } else {
                (((doc.current_page + 1) as f64 / doc.total_pages as f64) * 10000.0).round() / 100.0
            };
            doc.last_opened = now();
        }
        self.save_library()
    }

    pub fn load_draft(&self) -> Result<Draft> {
        read_json(&self.data.join("notepad_draft.json"))
    }

    pub fn save_draft(&self, draft: &Draft) -> Result<()> {
        atomic_json(&self.data.join("notepad_draft.json"), draft)
    }
}

pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e).with_context(|| format!("Reading {}", path.display())),
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => Ok(v),
        Err(_) => {
            let backup = path.with_file_name(format!(
                "{}.invalid-{}",
                path.file_name().unwrap_or_default().to_string_lossy(),
                uuid::Uuid::new_v4().simple()
            ));
            fs::rename(path, backup).context("Preserving an unreadable state file")?;
            Ok(T::default())
        }
    }
}

pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    atomic_write(path, &bytes)
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let from: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        for attempt in 0..6 {
            if unsafe {
                MoveFileExW(
                    from.as_ptr(),
                    to.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            } != 0
            {
                return Ok(());
            }
            let e = std::io::Error::last_os_error();
            if !matches!(e.raw_os_error(), Some(5 | 32 | 33)) || attempt == 5 {
                return Err(e).with_context(|| format!("Saving {}", path.display()));
            }
            std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
        }
        unreachable!()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_preserves_existing_and_unknown_fields() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        fs::create_dir_all(tmp.path().join("old\\data"))?;
        fs::write(
            tmp.path().join("old\\data\\settings.json"),
            r#"{"custom":{"keep":true},"voice":"old"}"#,
        )?;
        let mut state = State::open(tmp.path().join("new"), Some(&tmp.path().join("old")))?;
        state.set("voice", "changed")?;
        let state = State::open(tmp.path().join("new"), Some(&tmp.path().join("old")))?;
        assert_eq!(state.settings["custom"]["keep"], true);
        assert_eq!(state.get("voice", String::new()), "changed");
        Ok(())
    }
    #[test]
    fn corrupt_state_is_preserved_and_atomic_replacement_works() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut state = State::open(tmp.path().to_owned(), None)?;
        fs::write(state.data.join("settings.json"), b"{bad")?;
        state = State::open(tmp.path().to_owned(), None)?;
        state.set("theme", "dark")?;
        state.set("theme", "light")?;
        assert_eq!(fs::read_dir(&state.data)?.count(), 2);
        assert_eq!(
            State::open(tmp.path().to_owned(), None)?.get("theme", String::new()),
            "light"
        );
        Ok(())
    }
    #[test]
    fn same_filename_has_independent_progress() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut s = State::open(tmp.path().join("profile"), None)?;
        let a = s.register(&tmp.path().join("a\\book.pdf"), 5)?;
        let b = s.register(&tmp.path().join("b\\book.pdf"), 5)?;
        assert_ne!(a, b);
        s.progress(&a, 2, 4)?;
        assert_eq!(s.library.documents[&a].current_sentence, 4);
        assert_eq!(s.library.documents[&b].current_page, 0);
        Ok(())
    }
}
