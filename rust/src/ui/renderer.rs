use windows_sys::Win32::Graphics::{Gdi::*, GdiPlus::*};

struct Startup(usize);
impl Drop for Startup {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) };
    }
}
thread_local! {
    static STARTUP: Option<Startup> = {
        let mut token = 0;
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        (unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) } == Ok)
            .then_some(Startup(token))
    };
}

struct Owned<T>(*mut T, unsafe extern "system" fn(*mut T) -> Status);
impl<T> Owned<T> {
    fn new(delete: unsafe extern "system" fn(*mut T) -> Status) -> Self {
        Self(std::ptr::null_mut(), delete)
    }
}
impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.1)(self.0) };
        }
    }
}

fn argb(color: u32) -> u32 {
    0xff000000 | (color & 255) << 16 | color & 0xff00 | color >> 16
}

fn graphics(dc: HDC) -> Option<Owned<GpGraphics>> {
    if !STARTUP.with(|startup| startup.is_some()) {
        return None;
    }
    unsafe {
        let mut graphics = Owned::new(GdipDeleteGraphics);
        if GdipCreateFromHDC(dc, &mut graphics.0) != Ok {
            return None;
        }
        GdipSetPageUnit(graphics.0, UnitPixel);
        GdipSetSmoothingMode(graphics.0, SmoothingModeAntiAlias8x8);
        GdipSetTextRenderingHint(graphics.0, TextRenderingHintAntiAliasGridFit);
        Some(graphics)
    }
}

pub(super) fn rounded(
    dc: HDC,
    bounds: &windows_sys::Win32::Foundation::RECT,
    fill: Option<u32>,
    stroke: u32,
    radius: i32,
    width: f32,
) -> bool {
    let Some(graphics) = graphics(dc) else {
        return false;
    };
    unsafe {
        let mut path = Owned::new(GdipDeletePath);
        if GdipCreatePath(FillModeWinding, &mut path.0) != Ok {
            return false;
        }

        let x = bounds.left as f32 + width / 2.0;
        let y = bounds.top as f32 + width / 2.0;
        let w = (bounds.right - bounds.left) as f32 - width;
        let h = (bounds.bottom - bounds.top) as f32 - width;
        if w <= 0.0 || h <= 0.0 {
            return true;
        }
        let d = (radius as f32 * 2.0).min(w).min(h).max(1.0);
        for (x, y, angle) in [
            (x, y, 180.0),
            (x + w - d, y, 270.0),
            (x + w - d, y + h - d, 0.0),
            (x, y + h - d, 90.0),
        ] {
            if GdipAddPathArc(path.0, x, y, d, d, angle, 90.0) != Ok {
                return false;
            }
        }
        GdipClosePathFigure(path.0);
        if let Some(fill) = fill {
            let mut brush = Owned::new(GdipDeleteBrush);
            if GdipCreateSolidFill(argb(fill), (&mut brush.0 as *mut *mut GpBrush).cast()) != Ok
                || GdipFillPath(graphics.0, brush.0, path.0) != Ok
            {
                return false;
            }
        }
        let mut pen = Owned::new(GdipDeletePen);
        GdipCreatePen1(argb(stroke), width, UnitPixel, &mut pen.0) == Ok
            && GdipDrawPath(graphics.0, pen.0, path.0) == Ok
    }
}

pub(super) fn glyph(
    dc: HDC,
    font: HFONT,
    code: u16,
    bounds: &windows_sys::Win32::Foundation::RECT,
    color: u32,
) -> bool {
    let Some(graphics) = graphics(dc) else {
        return false;
    };
    unsafe {
        let mut description = LOGFONTW::default();
        if GetObjectW(
            font,
            size_of::<LOGFONTW>() as i32,
            (&mut description as *mut LOGFONTW).cast(),
        ) == 0
        {
            return false;
        }
        let mut font = Owned::new(GdipDeleteFont);
        let mut brush = Owned::new(GdipDeleteBrush);
        let mut format = Owned::new(GdipDeleteStringFormat);
        if GdipCreateFontFromLogfontW(dc, &description, &mut font.0) != Ok
            || GdipCreateSolidFill(argb(color), (&mut brush.0 as *mut *mut GpBrush).cast()) != Ok
            || GdipCreateStringFormat(StringFormatFlagsNoWrap, 0, &mut format.0) != Ok
        {
            return false;
        }
        GdipSetStringFormatAlign(format.0, StringAlignmentCenter);
        GdipSetStringFormatLineAlign(format.0, StringAlignmentCenter);
        let rect = RectF {
            X: bounds.left as f32,
            Y: bounds.top as f32,
            Width: (bounds.right - bounds.left) as f32,
            Height: (bounds.bottom - bounds.top) as f32,
        };
        if GdipSetClipRect(
            graphics.0,
            rect.X,
            rect.Y,
            rect.Width,
            rect.Height,
            CombineModeIntersect,
        ) != Ok
        {
            return false;
        }
        GdipDrawString(graphics.0, &code, 1, font.0, &rect, format.0, brush.0) == Ok
    }
}

pub(super) fn lines(dc: HDC, points: &[(i32, i32)], color: u32, width: f32) -> bool {
    let Some(graphics) = graphics(dc) else {
        return false;
    };
    unsafe {
        let mut pen = Owned::new(GdipDeletePen);
        if GdipCreatePen1(argb(color), width, UnitPixel, &mut pen.0) != Ok {
            return false;
        }
        let points: Vec<_> = points
            .iter()
            .map(|&(x, y)| PointF {
                X: x as f32,
                Y: y as f32,
            })
            .collect();
        GdipDrawLines(graphics.0, pen.0, points.as_ptr(), points.len() as i32) == Ok
    }
}

pub(super) fn backdrop(
    dc: HDC,
    bounds: &windows_sys::Win32::Foundation::RECT,
    colors: &[u32; 9],
) -> bool {
    let Some(graphics) = graphics(dc) else {
        return false;
    };
    unsafe {
        let x = bounds.left as f32;
        let y = bounds.top as f32;
        let w = (bounds.right - bounds.left) as f32;
        let h = (bounds.bottom - bounds.top) as f32;
        let points = [
            (0., 0.),
            (0.5, 0.),
            (1., 0.),
            (1., 0.5),
            (1., 1.),
            (0.5, 1.),
            (0., 1.),
            (0., 0.5),
        ]
        .map(|(px, py)| PointF {
            X: x + px * w,
            Y: y + py * h,
        });
        let mut brush = Owned::new(GdipDeleteBrush);
        let dest = (&mut brush.0 as *mut *mut GpBrush).cast();
        if GdipCreatePathGradient(points.as_ptr(), 8, WrapModeClamp, dest) != Ok {
            return false;
        }

        let gradient = brush.0.cast();
        let surround = [0, 1, 2, 5, 8, 7, 6, 3].map(|index| argb(colors[index]));
        let mut count = 8;
        GdipSetPathGradientSurroundColorsWithCount(gradient, surround.as_ptr(), &mut count);
        GdipSetPathGradientCenterColor(gradient, argb(colors[4]));
        GdipFillRectangle(graphics.0, brush.0, x, y, w, h) == Ok
    }
}

pub(super) fn fill(dc: HDC, bounds: &windows_sys::Win32::Foundation::RECT, color: u32) -> bool {
    let Some(graphics) = graphics(dc) else {
        return false;
    };
    unsafe {
        GdipSetSmoothingMode(graphics.0, SmoothingModeNone);
        let mut brush = Owned::new(GdipDeleteBrush);
        GdipCreateSolidFill(argb(color), (&mut brush.0 as *mut *mut GpBrush).cast()) == Ok
            && GdipFillRectangle(
                graphics.0,
                brush.0,
                bounds.left as f32,
                bounds.top as f32,
                (bounds.right - bounds.left) as f32,
                (bounds.bottom - bounds.top) as f32,
            ) == Ok
    }
}

pub(super) fn present(
    dc: HDC,
    bounds: &windows_sys::Win32::Foundation::RECT,
    draw: impl FnOnce(HDC),
) -> bool {
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    if width <= 0 || height <= 0 {
        return true;
    }
    unsafe {
        let buffer = CreateCompatibleDC(dc);
        if buffer.is_null() {
            return false;
        }
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        if bitmap.is_null() {
            DeleteDC(buffer);
            return false;
        }
        let previous = SelectObject(buffer, bitmap);
        SetViewportOrgEx(buffer, -bounds.left, -bounds.top, std::ptr::null_mut());
        draw(buffer);
        let result = BitBlt(
            dc,
            bounds.left,
            bounds.top,
            width,
            height,
            buffer,
            bounds.left,
            bounds.top,
            SRCCOPY,
        ) != 0;
        SelectObject(buffer, previous);
        DeleteObject(bitmap);
        DeleteDC(buffer);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::RECT;

    #[test]
    fn curved_surfaces_have_antialiased_edges_and_respect_dc_clipping() {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, 64, 64);
            let previous = SelectObject(dc, bitmap);
            let bounds = RECT {
                left: 0,
                top: 0,
                right: 64,
                bottom: 64,
            };
            let brush = GetStockObject(DC_BRUSH);
            SetDCBrushColor(dc, 0);
            FillRect(dc, &bounds, brush);
            assert!(rounded(
                dc,
                &RECT {
                    left: 8,
                    top: 8,
                    right: 56,
                    bottom: 56
                },
                Some(0xffffff),
                0xffffff,
                12,
                1.0
            ));
            assert_eq!(GetPixel(dc, 32, 32), 0xffffff);
            assert_eq!(GetPixel(dc, 8, 8), 0);
            assert!(
                (8..24).any(|y| (8..24).any(|x| {
                    let pixel = GetPixel(dc, x, y);
                    pixel != 0 && pixel != 0xffffff
                })),
                "Curves must contain partially covered edge pixels"
            );
            FillRect(dc, &bounds, brush);
            let saved = SaveDC(dc);
            IntersectClipRect(dc, 24, 24, 40, 40);
            assert!(rounded(dc, &bounds, Some(0xffffff), 0xffffff, 8, 1.0));
            RestoreDC(dc, saved);
            assert_eq!(GetPixel(dc, 32, 32), 0xffffff);
            assert_eq!(GetPixel(dc, 20, 32), 0);
            FillRect(dc, &bounds, brush);
            assert!(glyph(
                dc,
                GetStockObject(DEFAULT_GUI_FONT),
                b'W' as u16,
                &RECT {
                    left: 24,
                    top: 24,
                    right: 40,
                    bottom: 40
                },
                0xffffff
            ));
            assert!(
                (24..40).any(|y| (24..40).any(|x| GetPixel(dc, x, y) != 0)),
                "Clipped glyph must remain visible"
            );
            assert!((0..64).all(|y| (0..64).all(|x| {
                (24..40).contains(&x) && (24..40).contains(&y) || GetPixel(dc, x, y) == 0
            })));
            FillRect(dc, &bounds, brush);
            let surface = RECT {
                left: 24,
                top: 24,
                right: 40,
                bottom: 40,
            };
            for _ in 0..2 {
                assert!(fill(dc, &surface, 0x808080));
                assert_eq!(GetPixel(dc, 24, 24), 0x808080);
                assert_eq!(GetPixel(dc, 39, 39), 0x808080);
                assert_eq!(GetPixel(dc, 23, 32), 0);
                assert_eq!(GetPixel(dc, 40, 32), 0);
            }
            let saved = SaveDC(dc);
            IntersectClipRect(dc, 28, 28, 36, 36);
            assert!(present(dc, &surface, |buffer| {
                assert!(fill(buffer, &surface, 0xffffff));
                assert_eq!(GetPixel(dc, 32, 32), 0x808080);
            }));
            RestoreDC(dc, saved);
            assert_eq!(GetPixel(dc, 32, 32), 0xffffff);
            assert_eq!(GetPixel(dc, 24, 24), 0x808080);
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }
}
