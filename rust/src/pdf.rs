use crate::{arabic, models::*, text};
use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use std::{
    collections::{HashMap, VecDeque},
    ffi::{CString, c_char, c_int, c_void},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

type Handle = *mut c_void;
type Document = Handle;
type Page = Handle;
type TextPage = Handle;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

macro_rules! api {
    ($($name:ident: $ty:ty),* $(,)?) => {
        #[allow(non_snake_case)]
        struct Api { _library: Library, $($name: $ty,)* }
        #[allow(non_snake_case)]
        impl Api {
            unsafe fn load(path: &Path) -> Result<Self> {
                let library = unsafe { Library::new(path) }.with_context(|| format!("Loading {}", path.display()))?;
                $(let $name = unsafe { *library.get::<$ty>(concat!(stringify!($name), "\0").as_bytes())? };)*
                Ok(Self { _library: library, $($name,)* })
            }
        }
    }
}

api! {
    FPDF_InitLibrary: unsafe extern "C" fn(),
    FPDF_LoadDocument: unsafe extern "C" fn(*const c_char, *const c_char) -> Document,
    FPDF_CloseDocument: unsafe extern "C" fn(Document),
    FPDF_GetLastError: unsafe extern "C" fn() -> u32,
    FPDF_GetPageCount: unsafe extern "C" fn(Document) -> c_int,
    FPDF_GetPageSizeByIndexF: unsafe extern "C" fn(Document, c_int, *mut PageSize) -> c_int,
    FPDF_LoadPage: unsafe extern "C" fn(Document, c_int) -> Page,
    FPDF_ClosePage: unsafe extern "C" fn(Page),
    FPDF_PageToDevice: unsafe extern "C" fn(Page, c_int, c_int, c_int, c_int, c_int, f64, f64, *mut c_int, *mut c_int) -> c_int,
    FPDFText_LoadPage: unsafe extern "C" fn(Page) -> TextPage,
    FPDFText_ClosePage: unsafe extern "C" fn(TextPage),
    FPDFText_CountChars: unsafe extern "C" fn(TextPage) -> c_int,
    FPDFText_GetUnicode: unsafe extern "C" fn(TextPage, c_int) -> u32,
    FPDFText_GetFontInfo: unsafe extern "C" fn(TextPage, c_int, *mut c_void, u32, *mut c_int) -> u32,
    FPDFText_GetTextObject: unsafe extern "C" fn(TextPage, c_int) -> Handle,
    FPDFTextObj_GetFont: unsafe extern "C" fn(Handle) -> Handle,
    FPDFTextObj_GetTextRenderMode: unsafe extern "C" fn(Handle) -> c_int,
    FPDFText_GetCharBox: unsafe extern "C" fn(TextPage, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> c_int,
    FPDFBitmap_CreateEx: unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> Handle,
    FPDFBitmap_Destroy: unsafe extern "C" fn(Handle),
    FPDFBitmap_FillRect: unsafe extern "C" fn(Handle, c_int, c_int, c_int, c_int, u32) -> c_int,
    FPDF_RenderPageBitmap: unsafe extern "C" fn(Handle, Page, c_int, c_int, c_int, c_int, c_int, c_int),
    FPDFBookmark_GetFirstChild: unsafe extern "C" fn(Document, Handle) -> Handle,
    FPDFBookmark_GetNextSibling: unsafe extern "C" fn(Document, Handle) -> Handle,
    FPDFBookmark_GetTitle: unsafe extern "C" fn(Handle, *mut c_void, u32) -> u32,
    FPDFBookmark_GetDest: unsafe extern "C" fn(Document, Handle) -> Handle,
    FPDFBookmark_GetAction: unsafe extern "C" fn(Handle) -> Handle,
    FPDFAction_GetDest: unsafe extern "C" fn(Document, Handle) -> Handle,
    FPDFDest_GetDestPageIndex: unsafe extern "C" fn(Document, Handle) -> c_int,
}

static API: OnceLock<Arc<Api>> = OnceLock::new();
static GATE: Mutex<()> = Mutex::new(());

fn font_key(name: &str) -> &str {
    name.split_once('+')
        .filter(|(prefix, _)| prefix.len() == 6 && prefix.bytes().all(|c| c.is_ascii_uppercase()))
        .map_or(name, |(_, name)| name)
}

fn font_dictionaries(path: &Path) -> HashMap<String, (usize, usize)> {
    let mut result = HashMap::new();
    let Ok(document) = lopdf::Document::load(path) else {
        return result;
    };
    for object in document.objects.values() {
        let Ok(dict) = object.as_dict() else { continue };
        let Ok(name) = dict.get(b"BaseFont").and_then(lopdf::Object::as_name) else {
            continue;
        };
        let Ok(mapping) = dict.get(b"ToUnicode") else {
            continue;
        };
        let Ok((_, mapping)) = document.dereference(mapping) else {
            continue;
        };
        let Ok(stream) = mapping.as_stream() else {
            continue;
        };
        let bytes = stream
            .decompressed_content()
            .unwrap_or_else(|_| stream.content.clone());
        let counts = cmap_counts(&bytes);
        let name = String::from_utf8_lossy(name);
        result
            .entry(font_key(&name).to_string())
            // Same-name dictionaries cannot establish a unique Arabic origin.
            .and_modify(|previous: &mut (usize, usize)| {
                previous.0 = previous.0.min(counts.0);
                previous.1 = previous.1.max(counts.1);
            })
            .or_insert(counts);
    }
    result
}

fn cmap_counts(bytes: &[u8]) -> (usize, usize) {
    let source = String::from_utf8_lossy(bytes);
    let source = source
        .lines()
        .map(|line| line.split('%').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let token = regex::Regex::new(r"<[0-9a-fA-F\s]+>|\[|\]|[^\s<>\[\]]+").unwrap();
    let tokens: Vec<_> = token.find_iter(&source).map(|m| m.as_str()).collect();
    let mut counts = (0, 0);
    let count = |bytes: &[u8], counts: &mut (usize, usize)| {
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units);
        counts.0 += usize::from(text.chars().any(arabic::is_arabic));
        counts.1 += usize::from(text.chars().any(arabic::is_latin));
    };
    let hex_bytes = |token: &str| -> Option<Vec<u8>> {
        if !token.starts_with('<') || !token.ends_with('>') {
            return None;
        }
        let compact: String = token[1..token.len() - 1]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        hex::decode(compact).ok()
    };
    let number = |token: &str| -> Option<u32> {
        let bytes = hex_bytes(token)?;
        if bytes.len() > 4 {
            return None;
        }
        Some(bytes.into_iter().fold(0, |n, b| (n << 8) | b as u32))
    };
    let mut i = 0;
    while i < tokens.len() {
        let range = match tokens[i] {
            "beginbfchar" => false,
            "beginbfrange" => true,
            _ => {
                i += 1;
                continue;
            }
        };
        i += 1;
        while i < tokens.len() && !tokens[i].starts_with("end") {
            if !range {
                if let Some(bytes) = tokens.get(i + 1).and_then(|t| hex_bytes(t)) {
                    count(&bytes, &mut counts);
                }
                i += 2;
                continue;
            }
            let Some((&start, &end, &dest)) = tokens
                .get(i)
                .zip(tokens.get(i + 1))
                .zip(tokens.get(i + 2))
                .map(|((a, b), c)| (a, b, c))
            else {
                break;
            };
            let length = number(start)
                .zip(number(end))
                .and_then(|(a, b)| b.checked_sub(a))
                .map(|n| n as usize + 1)
                .unwrap_or(0);
            i += 3;
            if dest == "[" {
                let mut n = 0;
                while i < tokens.len() && tokens[i] != "]" {
                    if n < length
                        && let Some(bytes) = hex_bytes(tokens[i])
                    {
                        count(&bytes, &mut counts);
                    }
                    n += 1;
                    i += 1;
                }
                i += usize::from(i < tokens.len());
            } else if let Some(mut bytes) = hex_bytes(dest) {
                // Bound hostile ranges while retaining enough evidence for the ratio.
                for _ in 0..length.min(65536) {
                    count(&bytes, &mut counts);
                    for byte in bytes.iter_mut().rev() {
                        let carry;
                        (*byte, carry) = byte.overflowing_add(1);
                        if !carry {
                            break;
                        }
                    }
                }
            }
        }
    }
    counts
}

pub fn runtime_path(name: &str) -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("SPEAKALOUD_RUNTIME_DIR") {
        return std::path::PathBuf::from(dir).join(name);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let beside = exe.parent().unwrap_or_else(|| Path::new(".")).join(name);
    if beside.is_file() {
        return beside;
    }
    let arch = if cfg!(target_arch = "aarch64") {
        "win-arm64"
    } else {
        "win-x64"
    };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("vendor")
        .join(arch)
        .join("bin")
        .join(name)
}

fn runtime() -> Result<Arc<Api>> {
    if let Some(api) = API.get() {
        return Ok(api.clone());
    }
    let api = Arc::new(unsafe { Api::load(&runtime_path("pdfium.dll"))? });
    unsafe {
        (api.FPDF_InitLibrary)();
    }
    let _ = API.set(api.clone());
    Ok(api)
}

pub struct PdfBook {
    api: Arc<Api>,
    document: Document,
    pub sizes: Vec<PageSize>,
    pub contents: Vec<TocEntry>,
    cache: VecDeque<(usize, Arc<PageContent>)>,
    font_dictionaries: HashMap<String, (usize, usize)>,
}

pub struct PageImage {
    pub index: usize,
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

impl PdfBook {
    pub fn open(path: &Path) -> Result<Self> {
        let font_dictionaries = font_dictionaries(path);
        let _lock = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let api = runtime()?;
        let path = CString::new(path.to_string_lossy().as_bytes())?;
        let document = unsafe { (api.FPDF_LoadDocument)(path.as_ptr(), std::ptr::null()) };
        if document.is_null() {
            let code = unsafe { (api.FPDF_GetLastError)() };
            bail!(
                "{}",
                match code {
                    2 => "PDF file was not found or cannot be read.",
                    3 => "This file is not a valid or supported PDF.",
                    4 => "This PDF requires a password.",
                    5 => "The PDF uses unsupported security.",
                    _ => "PDFium could not open this document.",
                }
            );
        }
        let sizes = (|| -> Result<Vec<PageSize>> {
            let count = unsafe { (api.FPDF_GetPageCount)(document) };
            ensure!(count > 0, "This PDF has no pages.");
            let mut sizes = Vec::with_capacity(count as usize);
            for index in 0..count {
                let mut size = PageSize::default();
                ensure!(
                    unsafe { (api.FPDF_GetPageSizeByIndexF)(document, index, &mut size) } != 0
                        && size.width.is_finite()
                        && size.height.is_finite()
                        && size.width > 0.0
                        && size.height > 0.0,
                    "Invalid dimensions on PDF page {}",
                    index + 1
                );
                sizes.push(size);
            }
            Ok(sizes)
        })();
        let sizes = match sizes {
            Ok(sizes) => sizes,
            Err(error) => {
                unsafe {
                    (api.FPDF_CloseDocument)(document);
                }
                return Err(error);
            }
        };
        let mut book = Self {
            api,
            document,
            sizes,
            contents: vec![],
            cache: VecDeque::new(),
            font_dictionaries,
        };
        let first =
            unsafe { (book.api.FPDFBookmark_GetFirstChild)(document, std::ptr::null_mut()) };
        book.read_toc(first, 0, &mut std::collections::HashSet::new());
        Ok(book)
    }

    fn read_toc(
        &mut self,
        mut bookmark: Handle,
        level: usize,
        visited: &mut std::collections::HashSet<usize>,
    ) {
        while !bookmark.is_null() && level < 128 && visited.insert(bookmark as usize) {
            unsafe {
                let bytes =
                    (self.api.FPDFBookmark_GetTitle)(bookmark, std::ptr::null_mut(), 0) as usize;
                let mut title = vec![0u16; bytes.min(2_000_000).div_ceil(2)];
                if (2..=2_000_000).contains(&bytes) {
                    (self.api.FPDFBookmark_GetTitle)(
                        bookmark,
                        title.as_mut_ptr().cast(),
                        bytes as u32,
                    );
                    let mut dest = (self.api.FPDFBookmark_GetDest)(self.document, bookmark);
                    if dest.is_null() {
                        let action = (self.api.FPDFBookmark_GetAction)(bookmark);
                        if !action.is_null() {
                            dest = (self.api.FPDFAction_GetDest)(self.document, action);
                        }
                    }
                    if !dest.is_null() {
                        let page = (self.api.FPDFDest_GetDestPageIndex)(self.document, dest);
                        if page >= 0 && (page as usize) < self.sizes.len() {
                            let end = title.iter().position(|c| *c == 0).unwrap_or(title.len());
                            self.contents.push(TocEntry {
                                title: String::from_utf16_lossy(&title[..end]),
                                page: page as usize,
                                level,
                                ..Default::default()
                            });
                        }
                    }
                }
                let child = (self.api.FPDFBookmark_GetFirstChild)(self.document, bookmark);
                self.read_toc(child, level + 1, visited);
                bookmark = (self.api.FPDFBookmark_GetNextSibling)(self.document, bookmark);
            }
        }
    }

    pub fn content(&mut self, index: usize) -> Result<Arc<PageContent>> {
        if let Some(pos) = self.cache.iter().position(|(i, _)| *i == index) {
            let entry = self.cache.remove(pos).unwrap();
            let content = entry.1.clone();
            self.cache.push_back(entry);
            return Ok(content);
        }
        let size = *self.sizes.get(index).context("PDF page does not exist")?;
        let _lock = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let page = unsafe { (self.api.FPDF_LoadPage)(self.document, index as i32) };
        ensure!(!page.is_null(), "Could not load PDF page {}", index + 1);
        let text_page = unsafe { (self.api.FPDFText_LoadPage)(page) };
        if text_page.is_null() {
            unsafe {
                (self.api.FPDF_ClosePage)(page);
            }
            bail!("Could not extract text from PDF page {}", index + 1);
        }
        let mut words = Vec::new();
        let count = unsafe { (self.api.FPDFText_CountChars)(text_page) };
        let mut character_fonts = Vec::with_capacity(count.max(0) as usize);
        let mut fonts = HashMap::<usize, PdfFont>::new();
        let mut previous_font = None;
        // Keep raw samples before tokenization: a tab from a broken Arabic font is
        // evidence, not permission to concatenate its neighboring Latin glyphs.
        unsafe {
            for i in 0..count {
                let object = (self.api.FPDFText_GetTextObject)(text_page, i);
                let font_id = if object.is_null() {
                    0
                } else {
                    (self.api.FPDFTextObj_GetFont)(object) as usize
                };
                character_fonts.push(font_id);
                let font = fonts.entry(font_id).or_insert_with(|| {
                    let mut flags = 0;
                    let size = (self.api.FPDFText_GetFontInfo)(
                        text_page,
                        i,
                        std::ptr::null_mut(),
                        0,
                        &mut flags,
                    );
                    let mut name = vec![0u8; size.min(65536) as usize];
                    if size > 0 && size as usize <= name.len() {
                        (self.api.FPDFText_GetFontInfo)(
                            text_page,
                            i,
                            name.as_mut_ptr().cast(),
                            name.len() as u32,
                            &mut flags,
                        );
                    }
                    let name = String::from_utf8_lossy(&name)
                        .trim_end_matches('\0')
                        .to_string();
                    let (arabic_mappings, latin_mappings) = self
                        .font_dictionaries
                        .get(font_key(&name))
                        .copied()
                        .unwrap_or_default();
                    PdfFont {
                        name,
                        arabic_mappings,
                        latin_mappings,
                        ..Default::default()
                    }
                });
                if previous_font.is_some_and(|previous| previous != font_id) {
                    font.sample.push(' ');
                }
                if let Some(ch) = char::from_u32((self.api.FPDFText_GetUnicode)(text_page, i)) {
                    font.sample.push(ch);
                }
                previous_font = Some(font_id);
            }
        }
        let fonts: HashMap<_, _> = fonts.into_iter().map(|(id, f)| (id, Arc::new(f))).collect();
        let mut word = ReadingWord::default();
        let (mut line, mut block, mut offset) = (0, 0, 0);
        let mut last_box: Option<WordBox> = None;
        let finish = |word: &mut ReadingWord, words: &mut Vec<ReadingWord>, offset: &mut usize| {
            if !word.text.is_empty() {
                *offset += word.text.encode_utf16().count() + 1;
                words.push(std::mem::take(word));
            }
        };
        unsafe {
            for i in 0..count {
                let Some(ch) = char::from_u32((self.api.FPDFText_GetUnicode)(text_page, i)) else {
                    continue;
                };
                if ch.is_whitespace() {
                    finish(&mut word, &mut words, &mut offset);
                    if ch == '\n' {
                        line += 1;
                    }
                    continue;
                }
                let (mut l, mut r, mut bottom, mut top) = (0.0, 0.0, 0.0, 0.0);
                if (self.api.FPDFText_GetCharBox)(
                    text_page,
                    i,
                    &mut l,
                    &mut r,
                    &mut bottom,
                    &mut top,
                ) == 0
                {
                    continue;
                }
                let (mut x1, mut y1, mut x2, mut y2) = (0, 0, 0, 0);
                let (dw, dh) = ((size.width * 8.0) as i32, (size.height * 8.0) as i32);
                (self.api.FPDF_PageToDevice)(page, 0, 0, dw, dh, 0, l, top, &mut x1, &mut y1);
                (self.api.FPDF_PageToDevice)(page, 0, 0, dw, dh, 0, r, bottom, &mut x2, &mut y2);
                let b = WordBox {
                    x: x1.min(x2) as f64 / 8.0,
                    y: y1.min(y2) as f64 / 8.0,
                    width: ((x2 - x1).abs() as f64 / 8.0).max(0.1),
                    height: ((y2 - y1).abs() as f64 / 8.0).max(0.1),
                };
                if word.text.is_empty() {
                    if let Some(prev) = last_box
                        && (b.y - prev.y > prev.height * 0.7
                            || (b.y - prev.y).abs() > 5.0 && b.x < prev.x)
                    {
                        line += 1;
                        if b.y - prev.y - prev.height > 8.0 || (b.height - prev.height).abs() > 5.0
                        {
                            block += 1;
                        }
                    }
                    word = ReadingWord {
                        start: offset,
                        line,
                        block,
                        bounds: b,
                        text: String::new(),
                        ..Default::default()
                    };
                } else {
                    let right = (word.bounds.x + word.bounds.width).max(b.x + b.width);
                    let below = (word.bounds.y + word.bounds.height).max(b.y + b.height);
                    word.bounds.x = word.bounds.x.min(b.x);
                    word.bounds.y = word.bounds.y.min(b.y);
                    word.bounds.width = right - word.bounds.x;
                    word.bounds.height = below - word.bounds.y;
                }
                word.text.push(ch);
                word.glyphs.push(ReadingGlyph {
                    character: ch,
                    font: fonts[&character_fonts[i as usize]].clone(),
                    bounds: b,
                });
                last_box = Some(b);
            }
            finish(&mut word, &mut words, &mut offset);
            (self.api.FPDFText_ClosePage)(text_page);
            (self.api.FPDF_ClosePage)(page);
        }
        let result = Arc::new(PageContent {
            index,
            width: size.width as f64,
            height: size.height as f64,
            sentences: text::group(words),
        });
        self.cache.push_back((index, result.clone()));
        while self.cache.len() > 12 {
            self.cache.pop_front();
        }
        Ok(result)
    }

    pub fn render(&self, index: usize, width: i32, dark: bool) -> Result<PageImage> {
        let size = *self.sizes.get(index).context("PDF page does not exist")?;
        let width = width.clamp(1, 4096) as f64;
        let height = width * size.height as f64 / size.width as f64;
        let reduction = (16_000_000.0 / (width * height)).sqrt().min(1.0);
        let (width, height) = (
            (width * reduction).round().max(1.0) as i32,
            (height * reduction).round().max(1.0) as i32,
        );
        let _lock = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut image;
        unsafe {
            let page = (self.api.FPDF_LoadPage)(self.document, index as i32);
            ensure!(!page.is_null(), "Could not load PDF page {}", index + 1);
            let text = (self.api.FPDFText_LoadPage)(page);
            let stroked = !text.is_null()
                && (0..(self.api.FPDFText_CountChars)(text)).any(|i| {
                    let object = (self.api.FPDFText_GetTextObject)(text, i);
                    !object.is_null()
                        && matches!(
                            (self.api.FPDFTextObj_GetTextRenderMode)(object),
                            1 | 2 | 5 | 6
                        )
                });
            if !text.is_null() {
                (self.api.FPDFText_ClosePage)(text);
            }
            // PDFium clamps thin glyph strokes to a device pixel. Supersample only
            // stroked text and bound the temporary raster, not the retained bitmap.
            let scale = if stroked {
                ((16_000_000.0 / (width as f64 * height as f64)).sqrt() as i32).clamp(1, 3)
            } else {
                1
            };
            image = PageImage {
                index,
                width: width * scale,
                height: height * scale,
                pixels: vec![
                    255;
                    width as usize * height as usize * scale as usize * scale as usize * 4
                ],
            };
            let bitmap = (self.api.FPDFBitmap_CreateEx)(
                image.width,
                image.height,
                4,
                image.pixels.as_mut_ptr().cast(),
                image.width * 4,
            );
            if bitmap.is_null() {
                (self.api.FPDF_ClosePage)(page);
                bail!("Could not allocate PDF bitmap.");
            }
            (self.api.FPDFBitmap_FillRect)(bitmap, 0, 0, image.width, image.height, 0xffffffff);
            (self.api.FPDF_RenderPageBitmap)(bitmap, page, 0, 0, image.width, image.height, 0, 1);
            (self.api.FPDFBitmap_Destroy)(bitmap);
            (self.api.FPDF_ClosePage)(page);
            downsample(&mut image, scale);
        }
        if dark {
            for pixel in image.pixels.as_chunks_mut::<4>().0 {
                for c in &mut pixel[..3] {
                    *c = 233 - (*c as u16 * 201 / 255) as u8;
                }
            }
        }
        Ok(image)
    }
}

fn downsample(image: &mut PageImage, scale: i32) {
    if scale == 1 {
        return;
    }
    let (source_width, scale) = (image.width as usize, scale as usize);
    let (width, height) = (source_width / scale, image.height as usize / scale);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 4];
            for dy in 0..scale {
                for dx in 0..scale {
                    let offset = ((y * scale + dy) * source_width + x * scale + dx) * 4;
                    for (channel, sum) in sum.iter_mut().enumerate() {
                        *sum += image.pixels[offset + channel] as u32;
                    }
                }
            }
            let offset = (y * width + x) * 4;
            for (channel, sum) in sum.into_iter().enumerate() {
                image.pixels[offset + channel] =
                    ((sum + (scale * scale / 2) as u32) / (scale * scale) as u32) as u8;
            }
        }
    }
    image.width = width as i32;
    image.height = height as i32;
    image.pixels.truncate(width * height * 4);
    image.pixels.shrink_to_fit();
}

impl Drop for PdfBook {
    fn drop(&mut self) {
        let _lock = GATE.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            (self.api.FPDF_CloseDocument)(self.document);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_stroked_text_is_not_emboldened_and_retains_only_display_pixels() -> Result<()> {
        use lopdf::{Document, Stream, dictionary};
        let mut document = Document::with_version("1.5");
        let pages = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let content = document.add_object(Stream::new(
            dictionary! {},
            b"0.01 w BT /F1 20 Tf 1 Tr 10 20 Td (Thin strokes) Tj ET".to_vec(),
        ));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 150.into(), 60.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            "Contents" => content,
        });
        document.objects.insert(
            pages,
            dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }.into(),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", catalog);
        let mut file = tempfile::NamedTempFile::new()?;
        document.save_to(file.as_file_mut())?;
        let book = PdfBook::open(file.path())?;
        let image = book.render(0, 300, false)?;
        assert_eq!((image.width, image.height), (300, 120));
        assert_eq!(image.pixels.len(), 300 * 120 * 4);
        assert_eq!(image.pixels.capacity(), image.pixels.len());
        let ink: f64 = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| (255 - p[0]) as f64 / 255.0)
            .sum();
        assert!(
            ink > 100.0 && ink < 800.0,
            "Thin glyph outlines gained excessive ink: {ink}"
        );
        assert!(
            image
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 0 && p[0] < 255)
        );
        Ok(())
    }

    #[test]
    fn slide_pdf_wraps_across_blocks_without_splitting_the_sentence() -> Result<()> {
        use lopdf::{Document, Stream, dictionary};
        let mut document = Document::with_version("1.5");
        let pages = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let stream = b"BT /F1 24 Tf 40 450 Td
            (AD automatically publishes the list of) Tj 0 -38 Td
            (services it provides in DNS) Tj 0 -70 Td
            (A separate paragraph stays separate) Tj ET";
        let content = document.add_object(Stream::new(dictionary! {}, stream.to_vec()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 960.into(), 540.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            "Contents" => content,
        });
        document.objects.insert(
            pages,
            dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }.into(),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", catalog);
        let mut file = tempfile::NamedTempFile::new()?;
        document.save_to(file.as_file_mut())?;
        let mut book = PdfBook::open(file.path())?;
        let content = book.content(0)?;
        assert_eq!(
            content
                .sentences
                .iter()
                .map(Sentence::text)
                .collect::<Vec<_>>(),
            [
                "AD automatically publishes the list of services it provides in DNS",
                "A separate paragraph stays separate",
            ]
        );
        let words = &content.sentences[0].words;
        assert_ne!(words[0].line, words.last().unwrap().line);
        assert_ne!(words[0].block, words.last().unwrap().block);
        assert!(words.last().unwrap().bounds.y > words[0].bounds.y);
        Ok(())
    }

    #[test]
    #[ignore = "set SPEAKALOUD_WRAP_PDF, SPEAKALOUD_WRAP_PAGE and SPEAKALOUD_WRAP_TEXT"]
    fn local_pdf_keeps_expected_wrapped_text_in_one_sentence() -> Result<()> {
        let path = std::env::var_os("SPEAKALOUD_WRAP_PDF").context("SPEAKALOUD_WRAP_PDF")?;
        let page = std::env::var("SPEAKALOUD_WRAP_PAGE")?.parse::<usize>()? - 1;
        let expected = std::env::var("SPEAKALOUD_WRAP_TEXT")?;
        let mut book = PdfBook::open(Path::new(&path))?;
        let content = book.content(page)?;
        for sentence in &content.sentences {
            println!("{}", sentence.text());
        }
        let sentence = content
            .sentences
            .iter()
            .find(|sentence| sentence.text().contains(&expected))
            .context("Wrapped text was split into separate speech requests")?;
        assert_ne!(sentence.words[0].line, sentence.words.last().unwrap().line);
        Ok(())
    }

    fn legacy_font_pdf(mappings: &str, encoded: &str) -> Result<tempfile::NamedTempFile> {
        use lopdf::{Document, Stream, dictionary};
        let mut document = Document::with_version("1.5");
        let pages = document.new_object_id();
        let english = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let cmap = format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap
            /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
            /CMapName /LegacyArabic def /CMapType 2 def
            1 begincodespacerange <00> <ff> endcodespacerange
            {mappings}
            endcmap CMapName currentdict /CMap defineresource pop end end"
        );
        let cmap = document.add_object(Stream::new(dictionary! {}, cmap.into_bytes()));
        let legacy = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "LegacyArabic",
            "FirstChar" => 1, "LastChar" => 154, "Encoding" => "WinAnsiEncoding",
            "ToUnicode" => cmap,
        });
        let content = format!(
            "BT /English 14 Tf 40 700 Td
            (English F2, 5% + tax C# #12 #topic 4 * 6 remain.) Tj
            0 -30 Td /Legacy 14 Tf <{encoded}> Tj
            0 -30 Td /English 14 Tf (Next English paragraph.) Tj ET"
        );
        let content = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "English" => english, "Legacy" => legacy } },
            "Contents" => content,
        });
        document.objects.insert(
            pages,
            dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }.into(),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", catalog);
        let mut file = tempfile::NamedTempFile::new()?;
        document.save_to(file.as_file_mut())?;
        Ok(file)
    }

    #[test]
    fn legacy_arabic_pdf_samples_controls_and_whitespace_keep_english_and_geometry() -> Result<()> {
        let voice = crate::voices::resolve("cloud", "en-US-BrianNeural");
        for (case, mappings, encoded) in [
            (
                "sample-only",
                "1 beginbfchar <01> <0627> endbfchar",
                "010123",
            ),
            (
                "dominant-controls",
                "7 beginbfchar <01> <0627> <02> <0628> <03> <0004> <04> <0004>
                <05> <0015> <06> <0018> <07> <0004> endbfchar",
                "0102030405060741424323",
            ),
            (
                "legacy-whitespace",
                "3 beginbfchar <01> <0627> <02> <0628> <03> <062A> endbfchar",
                "0175095002252b03",
            ),
        ] {
            let file = legacy_font_pdf(mappings, encoded)?;
            let mut book = PdfBook::open(file.path())?;
            let content = book.content(0)?;
            let speech = content
                .sentences
                .iter()
                .map(|sentence| arabic::prepare(sentence, &voice).text)
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(
                speech, "English F2, 5% + tax C# #12 #topic 4 * 6 remain. Next English paragraph.",
                "{case}"
            );
            let source = content
                .sentences
                .iter()
                .flat_map(|s| &s.words)
                .collect::<Vec<_>>();
            assert!(
                source
                    .iter()
                    .any(|word| word.text.chars().any(arabic::is_arabic)),
                "{case}"
            );
            for sentence in &content.sentences {
                let prepared = arabic::prepare(sentence, &voice);
                for (word, index) in prepared.words.iter().zip(prepared.source_indices) {
                    let original = &sentence.words[index];
                    assert_eq!(
                        (word.start, word.end()),
                        (original.start, original.end()),
                        "{case}"
                    );
                    assert_eq!(
                        (word.bounds.x, word.bounds.y),
                        (original.bounds.x, original.bounds.y),
                        "{case}"
                    );
                }
                assert_eq!(
                    arabic::prepare(
                        sentence,
                        &Voice {
                            locale: "ar-SA".into(),
                            ..Default::default()
                        }
                    )
                    .text,
                    sentence.text(),
                    "{case}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn cmap_sparse_dictionary_counts_mappings_not_hex_source_codes() {
        assert_eq!(
            cmap_counts(
                br"
            3 beginbfchar
            <01> <0628>
            <02> <062A>
            <0628> <0023>
            endbfchar
        "
            ),
            (2, 0)
        );
        assert_eq!(
            cmap_counts(
                br"
            1 beginbfrange <01> <03> <0041> endbfrange
            1 beginbfrange <04> <05> [<0628> <062A>] endbfrange
        "
            ),
            (2, 3)
        );
        assert_eq!(
            cmap_counts(
                br"
            % <01> <0041> must not count
            1 beginbfchar <01> <D83BDE00> endbfchar
        "
            ),
            (1, 0)
        );
    }

    /// Opt-in, read-only check of any local mixed-language PDF; no document-specific rules.
    #[test]
    #[ignore = "set SPEAKALOUD_ARABIC_REGRESSION_PDF to a local PDF"]
    fn local_mixed_pdf_preserves_original_words_and_geometry() -> Result<()> {
        let path = std::env::var_os("SPEAKALOUD_ARABIC_REGRESSION_PDF")
            .context("Set SPEAKALOUD_ARABIC_REGRESSION_PDF")?;
        let mut book = PdfBook::open(Path::new(&path))?;
        let voice = crate::voices::resolve("cloud", "en-US-BrianNeural");
        for page in [0, 1, 2, 3, 15, 16, 17, 21, 22, 23] {
            if page >= book.sizes.len() {
                continue;
            }
            let content = book.content(page)?;
            let mut original = 0;
            let mut retained = 0;
            let mut evidence = HashMap::new();
            let mut removed_symbols = Vec::new();
            let mut removed_ascii = std::collections::BTreeMap::<char, usize>::new();
            for sentence in &content.sentences {
                let prepared = arabic::prepare(sentence, &voice);
                original += sentence.words.len();
                retained += prepared.words.len();
                assert_eq!(prepared.words.len(), prepared.source_indices.len());
                assert!(!prepared.text.chars().any(arabic::is_arabic));
                for (word, &source) in prepared.words.iter().zip(&prepared.source_indices) {
                    let source = &sentence.words[source];
                    assert_eq!(word.end(), source.end());
                    assert_eq!(word.start, source.start);
                    assert_eq!(word.bounds.x, source.bounds.x);
                    assert_eq!(word.bounds.y, source.bounds.y);
                }
                for (i, word) in sentence.words.iter().enumerate() {
                    if !prepared.source_indices.contains(&i)
                        && word.text.is_ascii()
                        && removed_symbols.len() < 12
                    {
                        removed_symbols.push(word.text.clone());
                    }
                    for glyph in &word.glyphs {
                        if glyph.character.is_ascii()
                            && !glyph.character.is_whitespace()
                            && glyph.font.arabic_mappings > 0
                        {
                            let single = Sentence {
                                words: vec![ReadingWord {
                                    text: glyph.character.to_string(),
                                    glyphs: vec![glyph.clone()],
                                    ..Default::default()
                                }],
                            };
                            if arabic::prepare(&single, &voice).text.is_empty() {
                                *removed_ascii.entry(glyph.character).or_default() += 1;
                            }
                        }
                        evidence.entry(glyph.font.name.clone()).or_insert_with(|| {
                            let font = &glyph.font;
                            (
                                font.arabic_mappings,
                                font.latin_mappings,
                                font.sample
                                    .chars()
                                    .filter(|c| arabic::is_arabic(*c))
                                    .count(),
                                font.sample
                                    .chars()
                                    .filter(|c| c.is_control() && !c.is_whitespace())
                                    .count(),
                                font.sample
                                    .split(|c: char| !arabic::is_latin(c))
                                    .map(|s| s.chars().count())
                                    .max()
                                    .unwrap_or(0),
                            )
                        });
                    }
                }
            }
            eprintln!(
                "page {} words {original}->{retained}; removed words {removed_symbols:?}; Arabic-origin ASCII {removed_ascii:?}; font evidence (CMap Arabic, Latin; sample Arabic, controls, longest Latin run): {evidence:?}",
                page + 1
            );
        }
        Ok(())
    }

    #[test]
    fn independent_documents_serialize_native_lifetimes() -> Result<()> {
        let threads: Vec<_> = (0..2)
            .map(|_| {
                std::thread::spawn(|| -> Result<()> {
                    let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
                        .parent()
                        .unwrap()
                        .join("sample_book.pdf");
                    for _ in 0..5 {
                        let mut book = PdfBook::open(&sample)?;
                        ensure!(!book.content(0)?.sentences.is_empty(), "Missing text");
                    }
                    Ok(())
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap()?;
        }
        Ok(())
    }
    #[test]
    fn sample_extracts_words_and_renders_exact_pixel_width() -> Result<()> {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("sample_book.pdf");
        let mut book = PdfBook::open(&sample)?;
        let content = book.content(0)?;
        ensure!(!content.sentences.is_empty(), "Sample PDF has no text");
        for w in content.sentences.iter().flat_map(|s| &s.words) {
            assert!(w.bounds.width > 0.0 && w.bounds.height > 0.0);
            assert!(w.bounds.x > -2.0 && w.bounds.x < content.width + 2.0);
        }
        let image = book.render(0, 1197, true)?;
        assert_eq!(image.width, 1197);
        assert_eq!(
            image.pixels.len(),
            image.width as usize * image.height as usize * 4
        );
        assert!(image.pixels.windows(4).any(|p| p[0] != image.pixels[0]));
        Ok(())
    }
}
