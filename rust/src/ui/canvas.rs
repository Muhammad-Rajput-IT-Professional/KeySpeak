use super::*;

fn fit_page_scale(size: PageSize, width: i32, height: i32, margin: i32) -> f64 {
    let horizontal = (width - margin * 2).max(1) as f64 / size.width.max(1.0) as f64;
    let vertical = (height - margin * 2).max(1) as f64 / size.height.max(1.0) as f64;
    horizontal.min(vertical).min(3.0)
}

impl App {
    pub(super) fn schedule_render(&self) {
        if self.notepad || self.sizes.is_empty() {
            return;
        }
        unsafe {
            SetTimer(self.hwnd, TIMER_RENDER, 65, None);
        }
    }

    pub(super) fn zoom(&mut self, delta: f64) {
        if self.notepad {
            if let Some(editor) = &mut self.editor {
                editor.set_scale((editor.scale() + delta).clamp(0.5, 3.0));
                self.draft_dirty = true;
                unsafe {
                    SetTimer(self.hwnd, TIMER_DRAFT, 1000, None);
                }
            }
        } else {
            self.fit = false;
            self.zoom = (self.zoom + delta).clamp(0.2, 3.0);
            self.rebuild_pages();
        }
    }

    pub(super) fn rebuild_pages(&mut self) {
        if self.notepad || self.sizes.is_empty() {
            return;
        }
        self.revision += 1;
        self.requested.clear();
        self.surfaces.clear();
        self.layouts.clear();
        if let Some(pdf) = &self.pdf {
            pdf.revision.store(self.revision, Ordering::Release);
        }
        let viewport = client(self.canvas);
        let width = viewport.right;
        let margin = self.u(12);
        let first = if self.continuous { 0 } else { self.page };
        let last = if self.continuous {
            self.sizes.len()
        } else {
            self.page + 1
        };
        let mut y = margin;
        for index in first..last {
            let size = self.sizes[index];
            let factor = if self.fit {
                fit_page_scale(size, width, viewport.bottom, margin)
            } else {
                self.zoom
            };
            if index == self.page {
                self.zoom = factor;
            }
            let page_width = (size.width as f64 * factor).round().clamp(1.0, 1_000_000.0) as i32;
            let height = (size.height as f64 * factor)
                .round()
                .clamp(1.0, 1_000_000.0) as i32;
            self.layouts.push(Layout {
                index,
                x: ((width - page_width) / 2).max(margin),
                y,
                width: page_width,
                height,
            });
            y = y.saturating_add(height).saturating_add(margin);
        }
        self.scroll_y = self
            .layouts
            .iter()
            .find(|l| l.index == self.page)
            .map_or(0, |l| (l.y - margin).max(0));
        self.scroll_x = 0;
        set_text(self.h(ZOOM_LABEL), &format!("{:.0}%", self.zoom * 100.0));
        self.update_viewport();
    }

    pub(super) fn update_viewport(&mut self) {
        if self.notepad {
            return;
        }
        let r = client(self.canvas);
        let extent_y = self.layouts.last().map_or(0, |l| {
            l.y.saturating_add(l.height).saturating_add(self.u(12))
        });
        let extent_x = self
            .layouts
            .iter()
            .map(|l| l.x.saturating_add(l.width).saturating_add(self.u(12)))
            .max()
            .unwrap_or(0);
        self.scroll_y = self.scroll_y.clamp(0, (extent_y - r.bottom).max(0));
        self.scroll_x = self.scroll_x.clamp(0, (extent_x - r.right).max(0));
        unsafe {
            for (bar, extent, page, position) in [
                (SB_VERT, extent_y, r.bottom, self.scroll_y),
                (SB_HORZ, extent_x, r.right, self.scroll_x),
            ] {
                SetScrollInfo(
                    self.canvas,
                    bar,
                    &SCROLLINFO {
                        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                        nMin: 0,
                        nMax: extent.saturating_sub(1),
                        nPage: page.max(0) as u32,
                        nPos: position,
                        ..Default::default()
                    },
                    1,
                );
            }
        }
        let pad = self.u(80);
        let visible: Vec<_> = self
            .layouts
            .iter()
            .filter(|l| {
                l.y + l.height >= self.scroll_y - pad && l.y <= self.scroll_y + r.bottom + pad
            })
            .copied()
            .collect();
        let needed: HashSet<_> = visible.iter().map(|l| l.index).collect();
        self.surfaces.retain(|i, _| needed.contains(i));
        for layout in visible {
            if !self.surfaces.contains_key(&layout.index)
                && self.requested.insert(layout.index)
                && let Some(pdf) = &self.pdf
            {
                let _ = pdf.sender.send(PdfJob::Render {
                    generation: self.generation,
                    revision: self.revision,
                    index: layout.index,
                    width: layout.width,
                    dark: self.dark,
                });
            }
        }
        if self.continuous
            && !self.playing
            && let Some(layout) = self
                .layouts
                .iter()
                .find(|l| l.y + l.height > self.scroll_y + self.u(60))
            && self.page != layout.index
        {
            self.page = layout.index;
            self.sentence = 0;
            self.start_word = 0;
            set_text(self.h(PAGE), &(self.page + 1).to_string());
            self.sync_contents();
            self.use_page();
            if let Err(e) = self.save_progress() {
                self.error(e);
            }
        }
        invalidate(self.canvas);
    }

    pub(super) fn use_page(&mut self) {
        if self.notepad {
            return;
        }
        if let Some(content) = self
            .surfaces
            .get(&self.page)
            .map(|surface| &surface.content)
            .or_else(|| self.speech_pages.get(&self.page))
        {
            self.sentences = content.sentences.clone();
            self.sentence = self.sentence.min(self.sentences.len().saturating_sub(1));
            self.update_player();
            if self.sentences.is_empty() {
                self.status("This page has no extractable text. Scanned PDFs require OCR.");
            } else if !self.playing && !self.synthesizing {
                self.status("Click any PDF word to read from it.");
            }
            if let Some((sentence, word)) = self.pending_play.take() {
                let result = if self.sentences.is_empty() && self.page + 1 < self.sizes.len() {
                    self.go_page(self.page + 1).map(|_| {
                        self.pending_play = Some((0, 0));
                    })
                } else {
                    self.play(sentence.min(self.sentences.len().saturating_sub(1)), word)
                };
                if let Err(e) = result {
                    self.error(e);
                }
            }
        }
    }

    fn canvas_click(&mut self, x: i32, y: i32) -> Result<()> {
        let x = x + self.scroll_x;
        let y = y + self.scroll_y;
        let Some(layout) = self
            .layouts
            .iter()
            .find(|l| x >= l.x && x <= l.x + l.width && y >= l.y && y <= l.y + l.height)
            .copied()
        else {
            return Ok(());
        };
        let Some(surface) = self.surfaces.get(&layout.index) else {
            return Ok(());
        };
        let px = (x - layout.x) as f64 / layout.width as f64 * surface.content.width;
        let py = (y - layout.y) as f64 / layout.height as f64 * surface.content.height;
        let hit = surface
            .content
            .sentences
            .iter()
            .enumerate()
            .find_map(|(s, sentence)| {
                sentence
                    .words
                    .iter()
                    .position(|w| w.bounds.contains(px, py))
                    .map(|w| (s, w))
            });
        if let Some((sentence, word)) = hit {
            self.page = layout.index;
            self.sentences = surface.content.sentences.clone();
            set_text(self.h(PAGE), &(self.page + 1).to_string());
            self.sync_contents();
            self.play(sentence, word)?;
        }

        Ok(())
    }

    pub(super) fn canvas_context_read(&mut self, x: i32, y: i32) -> Result<()> {
        self.canvas_click(x, y)
    }

    fn paint_canvas(&self, dc: HDC) {
        unsafe {
            let r = client(self.canvas);
            let brush = CreateSolidBrush(fluent::colors().panel);
            FillRect(dc, &r, brush);
            DeleteObject(brush);
            if self.sizes.is_empty() {
                fluent::welcome(self.canvas, dc);
            }
            for layout in &self.layouts {
                let (x, y) = (layout.x - self.scroll_x, layout.y - self.scroll_y);
                if y + layout.height < 0 || y > r.bottom {
                    continue;
                }
                if let Some(surface) = self.surfaces.get(&layout.index) {
                    blit(dc, x, y, layout.width, layout.height, &surface.image);
                    if layout.index == self.page
                        && let Some(word) = self.active_word
                        && let Some(sentence) = self.sentences.get(self.sentence)
                    {
                        if self.state.get("native_highlight_sentence", true) {
                            for w in &sentence.words {
                                self.paint_highlight(dc, layout, surface, w.bounds, false);
                            }
                        }
                        if self.state.get("native_highlight_word", true)
                            && let Some(w) = sentence.words.get(word)
                        {
                            self.paint_highlight(dc, layout, surface, w.bounds, true);
                        }
                    }
                } else {
                    let brush = CreateSolidBrush(if self.dark { 0x202020 } else { 0xffffff });
                    FillRect(
                        dc,
                        &RECT {
                            left: x,
                            top: y,
                            right: x + layout.width,
                            bottom: y + layout.height,
                        },
                        brush,
                    );
                    DeleteObject(brush);
                }
            }
        }
    }

    fn paint_highlight(
        &self,
        dc: HDC,
        layout: &Layout,
        surface: &Surface,
        bounds: WordBox,
        active: bool,
    ) {
        let image = &surface.image;
        let factor = image.width as f64 / surface.content.width;
        let x = ((bounds.x - 1.0) * factor).floor().max(0.0) as i32;
        let y = ((bounds.y - 1.0) * factor).floor().max(0.0) as i32;
        let right = ((bounds.x + bounds.width + 1.0) * factor)
            .ceil()
            .min(image.width as f64) as i32;
        let bottom = ((bounds.y + bounds.height + 1.0) * factor)
            .ceil()
            .min(image.height as f64) as i32;
        if right <= x || bottom <= y {
            return;
        }
        let width = right - x;
        let height = bottom - y;
        let mut patch = PageImage {
            index: image.index,
            width,
            height,
            pixels: Vec::with_capacity(width as usize * height as usize * 4),
        };
        let target = if active {
            [0.0, 255.0, 255.0]
        } else {
            [243.0, 214.0, 178.0]
        };
        for row in y..bottom {
            let start = (row as usize * image.width as usize + x as usize) * 4;
            for pixel in image.pixels[start..start + width as usize * 4]
                .as_chunks::<4>()
                .0
            {
                let luma = (pixel[0] as f64 + pixel[1] as f64 + pixel[2] as f64) / 3.0;
                let ink = if self.dark {
                    ((luma - 32.0) / 201.0).clamp(0.0, 1.0)
                } else {
                    1.0 - luma / 255.0
                };
                for channel in target {
                    patch.pixels.push((channel * (1.0 - ink)).round() as u8);
                }
                patch.pixels.push(255);
            }
        }
        let scale_x = layout.width as f64 / image.width as f64;
        let scale_y = layout.height as f64 / image.height as f64;
        unsafe {
            blit(
                dc,
                layout.x - self.scroll_x + (x as f64 * scale_x).round() as i32,
                layout.y - self.scroll_y + (y as f64 * scale_y).round() as i32,
                (width as f64 * scale_x).ceil() as i32,
                (height as f64 * scale_y).ceil() as i32,
                &patch,
            );
        }
    }
}

unsafe fn blit(dc: HDC, x: i32, y: i32, width: i32, height: i32, image: &PageImage) {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: image.width,
            biHeight: -image.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        SetStretchBltMode(dc, COLORONCOLOR);
        StretchDIBits(
            dc,
            x,
            y,
            width,
            height,
            0,
            0,
            image.width,
            image.height,
            image.pixels.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

struct PaintBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}

impl PaintBuffer {
    fn new(target: HDC, width: i32, height: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(target);
            if dc.is_null() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(target, width, height);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() || previous as isize == GDI_ERROR as isize {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return None;
            }
            Some(Self {
                dc,
                bitmap,
                previous,
            })
        }
    }
}

impl Drop for PaintBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn paint_buffered(target: HDC, area: RECT, draw: impl FnOnce(HDC)) {
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    if width <= 0 || height <= 0 {
        return;
    }
    let Some(buffer) = PaintBuffer::new(target, width, height) else {
        draw(target);
        return;
    };
    unsafe {
        SetViewportOrgEx(buffer.dc, -area.left, -area.top, std::ptr::null_mut());
        draw(buffer.dc);
        BitBlt(
            target, area.left, area.top, width, height, buffer.dc, area.left, area.top, SRCCOPY,
        );
    }
}

pub(super) unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let result = unsafe { dispatch_window_message(hwnd, message, wparam, lparam) };
    if matches!(message, WM_MOUSEWHEEL | WM_VSCROLL | WM_HSCROLL) {
        flush_paint(hwnd);
    }
    if matches!(
        message,
        WM_NCPAINT
            | WM_PAINT
            | WM_NCMOUSEMOVE
            | WM_NCLBUTTONUP
            | WM_MOUSEWHEEL
            | WM_VSCROLL
            | WM_HSCROLL
    ) {
        fluent::scrollbars(hwnd);
    }
    result
}

unsafe fn dispatch_window_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        if message == WM_ERASEBKGND {
            return 1;
        }
        if message == WM_NCCREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        let Some(cell) = app_cell(hwnd) else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        let Ok(mut app) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                paint_buffered(dc, paint.rcPaint, |buffer| app.paint_canvas(buffer));
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_LBUTTONUP => {
                SetFocus(hwnd);
                if let Err(e) = app.canvas_click(lparam as i16 as i32, (lparam >> 16) as i16 as i32)
                {
                    app.error(e);
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) as i16) as f64 / 120.0;
                if control() {
                    app.zoom(if delta > 0.0 { 0.15 } else { -0.15 });
                } else {
                    if shift() {
                        app.scroll_x -= (delta * app.u(70) as f64) as i32;
                    } else {
                        app.scroll_y -= (delta * app.u(70) as f64) as i32;
                    }
                    app.update_viewport();
                }
                return 0;
            }
            WM_VSCROLL | WM_HSCROLL => {
                let vertical = message == WM_VSCROLL;
                let bar = if vertical { SB_VERT } else { SB_HORZ };
                let mut info = SCROLLINFO {
                    cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_ALL,
                    ..Default::default()
                };
                GetScrollInfo(hwnd, bar, &mut info);
                let action = (wparam & 0xffff) as i32;
                let value = match action {
                    SB_LINEUP => info.nPos - app.u(35),
                    SB_LINEDOWN => info.nPos + app.u(35),
                    SB_PAGEUP => info.nPos - info.nPage as i32,
                    SB_PAGEDOWN => info.nPos + info.nPage as i32,
                    SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
                    SB_TOP => 0,
                    SB_BOTTOM => info.nMax,
                    _ => info.nPos,
                };
                if vertical {
                    app.scroll_y = value;
                } else {
                    app.scroll_x = value;
                }
                app.update_viewport();
                return 0;
            }
            _ => {}
        }
        drop(app);
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fit_to_page_respects_both_viewport_dimensions() {
        for size in [
            super::PageSize {
                width: 600.0,
                height: 800.0,
            },
            super::PageSize {
                width: 1200.0,
                height: 600.0,
            },
            super::PageSize {
                width: 6000.0,
                height: 8000.0,
            },
        ] {
            let scale = super::fit_page_scale(size, 900, 700, 12);
            assert!(size.width as f64 * scale <= 876.0);
            assert!(size.height as f64 * scale <= 676.0);
        }
    }

    #[test]
    fn fit_to_page_adapts_to_small_and_resized_viewports() {
        let size = super::PageSize {
            width: 600.0,
            height: 800.0,
        };
        let small = super::fit_page_scale(size, 400, 300, 12);
        let large = super::fit_page_scale(size, 1200, 1000, 12);
        assert!(small > 0.0 && small < large);
        assert!(size.height as f64 * small <= 276.0);
        assert!(size.height as f64 * large <= 976.0);
    }

    use super::*;

    #[test]
    fn presents_only_completed_dirty_region_without_erasing_visible_pixels() {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let target = PaintBuffer::new(screen, 100, 100).unwrap();
            ReleaseDC(std::ptr::null_mut(), screen);
            let full = RECT {
                left: 0,
                top: 0,
                right: 100,
                bottom: 100,
            };
            let dirty = RECT {
                left: 23,
                top: 17,
                right: 81,
                bottom: 73,
            };
            let background = CreateSolidBrush(0x101010);
            let paper = CreateSolidBrush(0xe8e8e8);
            FillRect(target.dc, &full, background);
            paint_buffered(target.dc, dirty, |buffer| {
                FillRect(buffer, &full, paper);
                assert_eq!(GetPixel(target.dc, 30, 30), 0x101010);
            });
            assert_eq!(GetPixel(target.dc, 30, 30), 0xe8e8e8);
            assert_eq!(GetPixel(target.dc, 5, 5), 0x101010);
            assert_eq!(GetPixel(target.dc, 90, 90), 0x101010);
            DeleteObject(background);
            DeleteObject(paper);
        }
    }
}
