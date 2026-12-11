//! The raster backend: GDI for solid rectangles and text, plus text metrics
//! from the same fonts that will be used to paint.
//!
//! One `Renderer` owns a memory DC for measuring and a font/brush cache. It can
//! paint into the window DC or into an offscreen DIB, and both paths run the
//! same code — which is what makes `--screenshot` honest.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject, FillRect,
    GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextAlign, SetTextColor, TextOutW,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, HBRUSH, HDC, HFONT, OUT_TT_PRECIS,
    TA_BASELINE, TA_LEFT, TRANSPARENT, VARIABLE_PITCH,
};

use crate::html::Document;
use crate::layout::{BoxNode, Line, Metrics, Rect};
use crate::style::{Color, Computed};

pub const FONT_FACE: &str = "Segoe UI";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct FontKey {
    size: i32,
    bold: bool,
    italic: bool,
}

/// Everything about the frame that is not the document: how far the page is
/// scrolled, where it is drawn, and what colour shows through.
#[derive(Debug, Clone, Copy, Default)]
pub struct View {
    pub scroll: f32,
    pub viewport: Rect,
    pub background: Color,
}

pub struct Renderer {
    mem: HDC,
    fonts: RefCell<HashMap<FontKey, HFONT>>,
    brushes: RefCell<HashMap<u32, HBRUSH>>,
    /// Number of text runs drawn by the last `paint`, useful as a proof that
    /// something other than a background was rendered.
    pub painted_runs: RefCell<u64>,
}

impl Renderer {
    pub fn new() -> Option<Renderer> {
        let mem = unsafe { CreateCompatibleDC(ptr::null_mut()) };
        if mem.is_null() {
            return None;
        }
        Some(Renderer {
            mem,
            fonts: RefCell::new(HashMap::new()),
            brushes: RefCell::new(HashMap::new()),
            painted_runs: RefCell::new(0),
        })
    }

    fn font(&self, style: &Computed) -> HFONT {
        let key = FontKey {
            size: (style.font_size.round() as i32).clamp(1, 400),
            bold: style.bold,
            italic: style.italic,
        };
        if let Some(&font) = self.fonts.borrow().get(&key) {
            return font;
        }
        let face = to_wide(FONT_FACE);
        let weight = if key.bold { 700 } else { 400 };
        let font = unsafe {
            CreateFontW(
                -key.size,
                0,
                0,
                0,
                weight,
                u32::from(key.italic),
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_TT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(CLEARTYPE_QUALITY),
                u32::from(VARIABLE_PITCH),
                face.as_ptr(),
            )
        };
        self.fonts.borrow_mut().insert(key, font);
        font
    }

    fn brush(&self, color: Color) -> HBRUSH {
        let key = color.to_colorref();
        if let Some(&brush) = self.brushes.borrow().get(&key) {
            return brush;
        }
        let brush = unsafe { CreateSolidBrush(key) };
        self.brushes.borrow_mut().insert(key, brush);
        brush
    }

    /// Width of a run in pixels, measured with the exact font used to paint it.
    pub fn measure(&self, text: &str, style: &Computed) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let font = self.font(style);
        unsafe {
            SelectObject(self.mem, font);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let mut size = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
            if GetTextExtentPoint32W(self.mem, wide.as_ptr(), wide.len() as i32, &mut size) == 0 {
                return text.chars().count() as f32 * style.font_size * 0.5;
            }
            size.cx as f32
        }
    }

    // The device contexts handed in here come from `BeginPaint`, `GetDC` or a
    // DIB that this process owns; the safe wrapper would only move `unsafe` to
    // every call site without adding a check.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn fill(&self, hdc: HDC, rect: Rect, color: Color) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let brush = self.brush(color);
        let r = RECT {
            left: rect.x.round() as i32,
            top: rect.y.round() as i32,
            right: (rect.x + rect.w).round() as i32,
            bottom: (rect.y + rect.h).round() as i32,
        };
        unsafe {
            FillRect(hdc, &r, brush);
        }
    }

    /// Paints the whole tree. Coordinates are page coordinates; `view` decides
    /// what part of them reaches the device.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn paint(
        &self,
        hdc: HDC,
        root: &BoxNode,
        styles: &[Computed],
        doc: &Document,
        view: &View,
    ) {
        self.fill(hdc, view.viewport, view.background);
        let mut painted = 0u64;
        self.paint_box(hdc, root, styles, doc, view, &mut painted);
        *self.painted_runs.borrow_mut() = painted;
    }

    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn paint_box(
        &self,
        hdc: HDC,
        b: &BoxNode,
        styles: &[Computed],
        doc: &Document,
        view: &View,
        painted: &mut u64,
    ) {
        let style = &styles[b.node];
        let shifted = Rect {
            y: b.rect.y - view.scroll,
            ..b.rect
        };
        // Nothing below the fold costs anything: the subtree is skipped whole.
        if shifted.bottom() < view.viewport.y || shifted.y > view.viewport.bottom() {
            return;
        }

        if let Some(background) = style.background {
            if !b.anonymous {
                self.fill(hdc, shifted, background);
            }
        }

        if !b.anonymous {
            self.paint_border(hdc, b, style, view);
            let is_item = doc
                .element(b.node)
                .map(|element| element.name == "li")
                .unwrap_or(false);
            if is_item {
                self.paint_marker(hdc, b, style, view);
            }
        }

        for line in &b.lines {
            self.paint_line(hdc, line, styles, view, painted);
        }

        for child in &b.children {
            self.paint_box(hdc, child, styles, doc, view, painted);
        }
    }

    /// Draws the bullet of a list item. A marker is not a box, so it sits in the
    /// parent list's left padding. The text itself lives in an anonymous child,
    /// so the first line is searched for instead of assumed.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn paint_marker(&self, hdc: HDC, b: &BoxNode, style: &Computed, view: &View) {
        let Some(line) = first_line(b) else {
            return;
        };
        let font = self.font(style);
        let wide: Vec<u16> = "\u{2022}".encode_utf16().collect();
        unsafe {
            SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, style.color.to_colorref());
            SetTextAlign(hdc, TA_LEFT | TA_BASELINE);
            TextOutW(
                hdc,
                (b.rect.x - 14.0).round() as i32,
                (line.rect.y - view.scroll + line.baseline).round() as i32,
                wide.as_ptr(),
                wide.len() as i32,
            );
        }
    }

    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn paint_border(&self, hdc: HDC, b: &BoxNode, style: &Computed, view: &View) {
        let border = style.border;
        let top = b.rect.y - view.scroll;
        if border.top > 0.0 {
            self.fill(
                hdc,
                Rect {
                    x: b.rect.x,
                    y: top,
                    w: b.rect.w,
                    h: border.top,
                },
                style.border_color,
            );
        }
        if border.bottom > 0.0 {
            self.fill(
                hdc,
                Rect {
                    x: b.rect.x,
                    y: b.rect.bottom() - border.bottom - view.scroll,
                    w: b.rect.w,
                    h: border.bottom,
                },
                style.border_color,
            );
        }
        if border.left > 0.0 {
            self.fill(
                hdc,
                Rect {
                    x: b.rect.x,
                    y: top,
                    w: border.left,
                    h: b.rect.h,
                },
                style.border_color,
            );
        }
        if border.right > 0.0 {
            self.fill(
                hdc,
                Rect {
                    x: b.rect.right() - border.right,
                    y: top,
                    w: border.right,
                    h: b.rect.h,
                },
                style.border_color,
            );
        }
    }

    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn paint_line(
        &self,
        hdc: HDC,
        line: &Line,
        styles: &[Computed],
        view: &View,
        painted: &mut u64,
    ) {
        let y = line.rect.y - view.scroll;
        if y + line.rect.h < view.viewport.y || y > view.viewport.bottom() {
            return;
        }
        let mut x = line.rect.x;
        for run in &line.runs {
            if run.text.is_empty() {
                continue;
            }
            let style = &styles[run.style_of];
            let font = self.font(style);
            let wide: Vec<u16> = run.text.encode_utf16().collect();
            unsafe {
                SelectObject(hdc, font);
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, style.color.to_colorref());
                SetTextAlign(hdc, TA_LEFT | TA_BASELINE);
                TextOutW(
                    hdc,
                    x.round() as i32,
                    (y + line.baseline).round() as i32,
                    wide.as_ptr(),
                    wide.len() as i32,
                );
            }
            x += self.measure(&run.text, style);
            *painted += 1;
        }
    }
}

/// First line box anywhere under `b`, in paint order. Used for list markers.
fn first_line(b: &BoxNode) -> Option<&Line> {
    if let Some(line) = b.lines.first() {
        return Some(line);
    }
    b.children.iter().find_map(first_line)
}

impl Metrics for Renderer {
    fn measure(&self, text: &str, style: &Computed) -> f32 {
        Renderer::measure(self, text, style)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts.borrow().values() {
                DeleteObject(*font);
            }
            for brush in self.brushes.borrow().values() {
                DeleteObject(*brush);
            }
            DeleteDC(self.mem);
        }
    }
}
