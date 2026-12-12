// SPDX-License-Identifier: GPL-2.0-or-later
// FrogGBA palette and FrogN64 mark. See Data/licenses/FrogN64-UI.txt.
use alloc::{format, string::String, vec::Vec};
use frogn64_core::Frame;
use psp::{
    font::{Font, FontLib, GlyphMetrics},
    framebuffer::DoubleBuffer,
    sys::{self, DisplayPixelFormat},
};

const STRIDE: usize = 512;
const HEIGHT: usize = 272;
const WIDTH: usize = 480;
pub const BG: u32 = 0xff60_7840;
pub const TEXT: u32 = 0xff90_c860;
pub const SELECTED: u32 = 0xffe8_f8f8;
pub const INFO: u32 = 0xffb0_e090;
pub const HELP: u32 = 0xffb0_e0a0;
pub const DIR: u32 = 0xffa0_d078;
pub const PANEL: u32 = 0xff70_9050;

struct Glyph {
    alpha: [u8; 24 * 24],
    metrics: GlyphMetrics,
}

pub struct Screen {
    display: DoubleBuffer,
    glyphs: Vec<Glyph>,
}

impl Screen {
    pub fn new() -> Result<Self, psp::font::FontError> {
        // Cache firmware glyphs once, releasing font resources before allocating guest RAM.
        let lib = FontLib::new(1)?;
        let font = [9, 1]
            .into_iter()
            .filter_map(|index| lib.open(index).ok())
            .find(|font| {
                let probe = Glyph::load(font, 'A');
                probe.metrics.advance_x > 0.0 && probe.alpha.iter().any(|a| *a != 0)
            })
            .ok_or(psp::font::FontError::NotFound)?;
        let mut glyphs = Vec::with_capacity(224);
        for code in 32u8..=255 {
            glyphs.push(Glyph::load(&font, code as char));
        }
        let display = DoubleBuffer::new(DisplayPixelFormat::Psm8888, false);
        display.init();
        Ok(Self { display, glyphs })
    }

    fn buffer(display: &mut DoubleBuffer) -> &mut [u32] {
        // SAFETY: DoubleBuffer reserves two disjoint 512x272 8888 pages in VRAM.
        // The exclusive borrow ends before swap(). No GU or other VRAM user is active.
        unsafe { core::slice::from_raw_parts_mut(display.draw_buffer().cast(), STRIDE * HEIGHT) }
    }

    pub fn present(&mut self) {
        // Flip immediately inside vblank, so the old page can be reused on return.
        psp::display::wait_vblank_start();
        self.display.swap();
    }

    pub fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        let buf = Self::buffer(&mut self.display);
        for row in y..y + h {
            buf[row * STRIDE + x..row * STRIDE + x + w].fill(color);
        }
    }

    pub fn text(&mut self, x: usize, y: usize, text: &str, color: u32, max_width: usize) {
        let end = (x + max_width).min(WIDTH);
        let mut cursor = x as f32;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let code = if (' '..='ÿ').contains(&c) {
                c as usize
            } else {
                63
            };
            let glyph = &self.glyphs[code - 32];
            let advance = glyph.metrics.advance_x * SCALE;
            if cursor + advance > end as f32
                || (chars.peek().is_some() && cursor + advance + 7. > end as f32)
            {
                for i in 0..3 {
                    let dx = cursor as usize + i * 3;
                    if dx < end {
                        self.rect(dx, y - 1, 1, 1, color);
                    }
                }
                break;
            }
            let draw_x = (cursor + glyph.metrics.bearing_x * SCALE + 0.5) as i32;
            let draw_y = y as i32 - 1 - (glyph.metrics.bearing_y * SCALE + 0.5) as i32;
            let buf = Self::buffer(&mut self.display);
            glyph.draw(buf, draw_x, draw_y, color);
            cursor += advance;
        }
    }

    pub fn page(&mut self, title: &str, hint: &str) {
        Self::buffer(&mut self.display).fill(BG);
        self.text(6, 13, title, INFO, 248);
        self.text(284, 13, &clock(), INFO, 190);
        self.text(12, 264, hint, HELP, 340);
        self.text(366, 264, "FrogN64  Rust", HELP, 108);
    }

    pub fn frog(&mut self, title: &str, subtitle: &str) {
        self.rect(240, 44, 222, 154, PANEL);
        for (x, y, w, h) in [
            (302, 82, 26, 28),
            (374, 82, 26, 28),
            (302, 102, 98, 48),
            (290, 118, 122, 24),
        ] {
            self.rect(x, y, w, h, INFO);
        }
        for (x, y, w, h) in [(310, 90, 10, 12), (382, 90, 10, 12), (326, 132, 50, 4)] {
            self.rect(x, y, w, h, BG);
        }
        self.text(307, 176, "FrogN64", SELECTED, 132);
        self.text(240, 222, title, INFO, 222);
        self.text(240, 239, subtitle, HELP, 222);
    }

    pub fn video(&mut self, frame: Frame<'_>, wide: bool) {
        let w = if wide { WIDTH } else { 362 };
        let left = (WIDTH - w) / 2;
        let mut columns = [0usize; WIDTH];
        for (x, col) in columns[..w].iter_mut().enumerate() {
            *col = x * frame.width() / w;
        }
        let buf = Self::buffer(&mut self.display);
        for (y, row) in buf.chunks_exact_mut(STRIDE).enumerate() {
            row[..left].fill(0);
            row[left + w..WIDTH].fill(0);
            let src_y = y * frame.height() / HEIGHT;
            let pixels = &mut row[left..left + w];
            if frame.scaled_row(src_y, &columns[..w], pixels).is_none() {
                pixels.fill(0);
            }
        }
    }
}

const SCALE: f32 = 0.85;

impl Glyph {
    fn load(font: &Font, c: char) -> Self {
        let mut alpha = [0; 24 * 24];
        let metrics = font.render_glyph(c, &mut alpha, 24, 24).unwrap_or_default();
        Self { alpha, metrics }
    }

    fn draw(&self, buf: &mut [u32], x: i32, y: i32, color: u32) {
        let w = (self.metrics.width.min(23) as f32 * SCALE + 0.5) as i32;
        let h = (self.metrics.height.min(23) as f32 * SCALE + 0.5) as i32;
        for dy in 0..h {
            if !(0..HEIGHT as i32).contains(&(y + dy)) {
                continue;
            }
            for dx in 0..w {
                if !(0..WIDTH as i32).contains(&(x + dx)) {
                    continue;
                }
                let u = (dx as f32 * 256.0 / SCALE) as usize;
                let v = (dy as f32 * 256.0 / SCALE) as usize;
                let i = (v >> 8) * 24 + (u >> 8);
                let (fx, fy) = ((u & 255) as u32, (v & 255) as u32);
                let sample =
                    |n: usize| self.alpha[n] as u32 * (256 - fx) + self.alpha[n + 1] as u32 * fx;
                let a = (sample(i) * (256 - fy) + sample(i + 24) * fy) >> 16;
                if a == 0 {
                    continue;
                }
                let dst = &mut buf[(y + dy) as usize * STRIDE + (x + dx) as usize];
                let blend = |shift: u32| {
                    ((((*dst >> shift) & 255) * (255 - a) + ((color >> shift) & 255) * a) / 255)
                        << shift
                };
                *dst = 0xff00_0000 | blend(0) | blend(8) | blend(16);
            }
        }
    }
}

fn clock() -> String {
    let mut now = sys::ScePspDateTime::default();
    // SAFETY: the firmware fills one initialized date structure synchronously.
    unsafe { sys::sceRtcGetCurrentClockLocalTime(&mut now) };
    // SAFETY: no arguments or user pointers. Avoid polling unrelated power sensors.
    let percent = unsafe { sys::scePowerGetBatteryLifePercent() };
    let power = if percent >= 0 {
        format!("{percent}%")
    } else {
        String::from("AC")
    };
    format!(
        "{:02}/{:02} {:02}:{:02}   {power}",
        now.day, now.month, now.hour, now.minutes
    )
}
