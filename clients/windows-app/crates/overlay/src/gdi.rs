//! Text through GDI: Windows' own font fallback (every script, symbols) and
//! grey antialiasing, read back as coverage so it blends with real alpha.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject, ETO_OPTIONS, ExtTextOutW,
    GdiFlush, GetTextExtentPoint32W, GetTextFaceW, GetTextMetricsW, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    SelectObject, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
};
use windows::core::{HSTRING, PCWSTR};

use crate::text::{Font, Measure, Weight};

/// A 32-bit top-down bitmap in a memory device context.
pub struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    pub width: i32,
    pub height: i32,
}

impl Surface {
    /// A cleared (transparent) bitmap.
    pub fn new(width: i32, height: i32) -> Option<Surface> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: `info` lives through the call and `bits` receives the
        // address of the pixels, which the bitmap owns. Everything created
        // here is released in `drop`, or right here on failure.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            let Some(bitmap) = bitmap.ok().filter(|_| !bits.is_null()) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bitmap.into());
            Some(Surface {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    pub fn dc(&self) -> HDC {
        self.dc
    }

    pub fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: a 32-bit DIB section is exactly width * height * 4 bytes,
        // lives as long as `self`, and GdiFlush ends GDI's own writes to it.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.width as usize * self.height as usize * 4)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: the bitmap is taken out of the context before both go;
        // nothing else holds either handle.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// How much of each pixel some text covers.
pub struct Mask {
    pub width: usize,
    /// Pixels the mask starts left of the text, for glyphs that hang over.
    pub left: i32,
    pub coverage: Vec<u8>,
}

/// Fonts and a scratch bitmap. Used by one thread at a time.
pub struct Text {
    dc: HDC,
    fonts: RefCell<HashMap<Font, HFONT>>,
    /// Whether Windows 11's Segoe UI Variable is there.
    variable: Cell<Option<bool>>,
    scratch: RefCell<Option<Surface>>,
}

impl Text {
    pub fn new() -> Text {
        Text {
            // SAFETY: a memory context of the display; released in `drop`.
            // An invalid one only makes every measure below return nothing.
            dc: unsafe { CreateCompatibleDC(None) },
            fonts: RefCell::default(),
            variable: Cell::new(None),
            scratch: RefCell::new(None),
        }
    }

    fn create(face: &str, px: i32, weight: i32) -> HFONT {
        // SAFETY: a plain call; the face name lives through it.
        unsafe {
            CreateFontW(
                -px,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                &HSTRING::from(face),
            )
        }
    }

    /// Whether GDI has this font, not a stand-in for it.
    fn installed(&self, face: &str) -> bool {
        let f = Self::create(face, 12, 400);
        let mut name = [0u16; 64];
        // SAFETY: the font is selected only while its name is read, then
        // taken out and deleted.
        let n = unsafe {
            let old = SelectObject(self.dc, f.into());
            let n = GetTextFaceW(self.dc, Some(&mut name));
            SelectObject(self.dc, old);
            let _ = DeleteObject(f.into());
            n
        };
        String::from_utf16_lossy(&name[..(n.max(0) as usize).min(name.len())])
            .trim_end_matches('\0')
            .eq_ignore_ascii_case(face)
    }

    fn font(&self, f: Font) -> HFONT {
        if let Some(h) = self.fonts.borrow().get(&f) {
            return *h;
        }
        const VARIABLE: &str = "Segoe UI Variable Text";
        let variable = self.variable.get().unwrap_or_else(|| self.installed(VARIABLE));
        self.variable.set(Some(variable));
        let weight = match f.weight {
            Weight::Regular | Weight::Mono => 400,
            Weight::Medium => 500,
            Weight::Semibold => 600,
            Weight::Bold => 700,
        };
        let face = match f.weight {
            Weight::Mono => "Consolas",
            _ if variable => VARIABLE,
            _ => "Segoe UI",
        };
        let h = Self::create(face, f.px, weight);
        self.fonts.borrow_mut().insert(f, h);
        h
    }

    fn size(&self, text: &str, f: Font) -> SIZE {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        // SAFETY: the context and font are ours and `size` outlives the call.
        unsafe {
            SelectObject(self.dc, self.font(f).into());
            let _ = GetTextExtentPoint32W(self.dc, &wide, &mut size);
        }
        size
    }

    /// One line of text as coverage. None for nothing to draw.
    pub fn mask(&self, text: &str, f: Font) -> Option<Mask> {
        // Far beyond any label or card line; keeps a bitmap from exploding.
        const MOST: i32 = 8192;
        let size = self.size(text, f);
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        let left = f.px / 4 + 1;
        let (w, h) = ((size.cx + 2 * left).min(MOST), size.cy.min(MOST));
        let mut scratch = self.scratch.borrow_mut();
        if scratch.as_ref().is_none_or(|s| s.width < w || s.height < h) {
            *scratch = Some(Surface::new(w.max(256), h.max(64))?);
        }
        let s = scratch.as_mut()?;
        s.pixels().fill(0);
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the string's length is passed with it; the font is taken
        // out of the context again, so it may be deleted in `drop`.
        unsafe {
            let old = SelectObject(s.dc, self.font(f).into());
            SetBkMode(s.dc, TRANSPARENT);
            SetTextColor(s.dc, COLORREF(0x00FF_FFFF));
            let _ = ExtTextOutW(
                s.dc,
                left,
                0,
                ETO_OPTIONS(0),
                None,
                PCWSTR(wide.as_ptr()),
                wide.len() as u32,
                None,
            );
            SelectObject(s.dc, old);
        }
        let stride = s.width as usize * 4;
        let coverage = s
            .pixels()
            .chunks_exact(stride)
            .take(h as usize)
            // White on black with grey antialiasing: any channel is the coverage.
            .flat_map(|row| row.chunks_exact(4).take(w as usize).map(|p| p[1]))
            .collect();
        Some(Mask {
            width: w as usize,
            left,
            coverage,
        })
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        // SAFETY: deleting the context first lets go of the font selected in
        // it; every font was made here and none is used after this.
        unsafe {
            let _ = DeleteDC(self.dc);
            for f in self.fonts.borrow().values() {
                let _ = DeleteObject((*f).into());
            }
        }
    }
}

impl Measure for Text {
    fn width(&self, text: &str, font: Font) -> f64 {
        self.size(text, font).cx as f64
    }
    fn height(&self, font: Font) -> f64 {
        let mut m = TEXTMETRICW::default();
        // SAFETY: as in `size`.
        unsafe {
            SelectObject(self.dc, self.font(font).into());
            let _ = GetTextMetricsW(self.dc, &mut m);
        }
        m.tmHeight as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::font;

    #[test]
    fn real_text_is_measured_and_drawn() {
        let t = Text::new();
        let f = font(13.0, Weight::Regular, 1.0);
        assert!(t.width("wide text", f) > t.width("wide", f));
        assert!((13.0..30.0).contains(&t.height(f)), "{}", t.height(f));
        let m = t.mask("Ag", f).unwrap();
        assert_eq!(m.coverage.len() % m.width, 0);
        assert!(m.coverage.iter().any(|c| *c > 200));
        // Grey edges, not only on and off.
        assert!(m.coverage.iter().any(|c| (30..200).contains(c)));
        assert!(t.mask("", f).is_none());
        // The scratch bitmap is cleared between texts.
        let ink = |m: &Mask| m.coverage.iter().map(|c| *c as u64).sum::<u64>();
        t.mask("MMMMMMMM", f).unwrap();
        assert_eq!(ink(&t.mask("Ag", f).unwrap()), ink(&m));
    }
}
