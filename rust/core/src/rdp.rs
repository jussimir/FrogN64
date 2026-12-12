//! Synchronous high-level rasterizer. Coverage, blending and Z storage are
//! approximations. The color buffer itself is always in big-endian RDRAM.
use crate::Fault;
#[path = "rdp_edge.rs"]
mod edge;
#[path = "rdp_texture.rs"]
mod texture;
use texture::Textures;

type Color = [u8; 4];

/// Raw RDP triangle packets carry eight edge words, then optional shade,
/// texture and depth parameters. Both DPC DMA and RSP half commands use them.
pub(crate) fn edge_words(header: u32) -> usize {
    let flags = header >> 24;
    8 + 16 * (flags & 6).count_ones() as usize + 4 * (flags & 1) as usize
}

pub(crate) const MAX_EDGE_WORDS: usize = 8 + 16 + 16 + 4;

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Vertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub inv_w: f32,
    pub s: f32,
    pub t: f32,
    pub color: Color,
}

#[derive(Clone, Copy, Default)]
struct Image {
    base: usize,
    width: usize,
    size: u8,
    format: u8,
}

impl Image {
    fn new(w0: u32, w1: u32) -> Self {
        Self {
            base: (w1 & 0x03ff_ffff) as usize,
            width: (w0 & 4095) as usize + 1,
            size: ((w0 >> 19) & 3) as u8,
            format: ((w0 >> 21) & 7) as u8,
        }
    }
}

fn rgba16(value: u16) -> Color {
    let ch = |v: u16| (((v & 31) << 3) | ((v & 31) >> 2)) as u8;
    [
        ch(value >> 11),
        ch(value >> 6),
        ch(value >> 1),
        (value & 1) as u8 * 255,
    ]
}

fn packed(color: Color) -> u16 {
    (u16::from(color[0] >> 3) << 11)
        | (u16::from(color[1] >> 3) << 6)
        | (u16::from(color[2] >> 3) << 1)
        | u16::from(color[3] >> 7)
}

#[derive(Clone, Copy)]
struct Rect {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Default for Rect {
    fn default() -> Self {
        Self {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 1024,
        }
    }
}

impl Rect {
    fn decode(lo: u32, hi: u32, inclusive: bool) -> Self {
        let add = usize::from(inclusive);
        Self {
            left: (lo >> 14 & 1023) as usize,
            top: (lo >> 2 & 1023) as usize,
            right: (hi >> 14 & 1023) as usize + add,
            bottom: (hi >> 2 & 1023) as usize + add,
        }
    }
}

// Each cycle computes (A - B) * C + D independently for RGB and alpha.
// Decode once per SetCombine and discard products with a zero multiplier.
#[derive(Clone, Copy)]
struct Mux([u32; 8]);

impl Mux {
    fn decode(hi: u32, lo: u32) -> [Self; 2] {
        [
            [
                hi >> 20 & 15,
                lo >> 28,
                hi >> 15 & 31,
                lo >> 15 & 7,
                hi >> 12 & 7,
                lo >> 12 & 7,
                hi >> 9 & 7,
                lo >> 9 & 7,
            ],
            [
                hi >> 5 & 15,
                lo >> 24 & 15,
                hi & 31,
                lo >> 6 & 7,
                lo >> 21 & 7,
                lo >> 3 & 7,
                lo >> 18 & 7,
                lo & 7,
            ],
        ]
        .map(|mut inputs| {
            if inputs[0] == inputs[1] || inputs[2] >= 16 {
                inputs[..3].copy_from_slice(&[15, 15, 31]);
            }
            if inputs[4] == inputs[5] || inputs[6] == 7 {
                inputs[4..7].fill(7);
            }
            Self(inputs)
        })
    }

    // Propagate dependencies through COMBINED and COMBINED_ALPHA, so a
    // discarded first cycle never triggers a spurious texture access.
    fn texture_inputs(self, [rgb, alpha]: [bool; 2]) -> [bool; 2] {
        let [a, b, c, d, aa, ab, ac, ad] = self.0;
        let uses = |id, previous| matches!(id, 1 | 2) || (id == 0 && previous);
        [
            [a, b, c, d].into_iter().any(|id| uses(id, rgb))
                || matches!(c, 8 | 9)
                || (c == 7 && alpha),
            [aa, ab, ad].into_iter().any(|id| uses(id, alpha)) || matches!(ac, 1 | 2),
        ]
    }
}

#[derive(Default)]
pub(crate) struct Rdp {
    pub full_sync: bool,
    pub triangles: u32,
    target: Image,
    depth_base: Option<usize>,
    scissor: Rect,
    textures: Textures,
    high: u32,
    low: u32,
    combine: Option<[Mux; 2]>,
    fill: Color,
    primitive: Color,
    environment: Color,
    blend: Color,
    fog: Color,
    prim_z: u16,
    prim_lod: u8,
}

impl Rdp {
    pub fn command(
        &mut self,
        ram: &mut [u8],
        w0: u32,
        w1: u32,
        extra: Option<(u32, u32)>,
    ) -> Result<(), Fault> {
        match w0 >> 24 {
            0xff => {
                let img = Image::new(w0, w1);
                if img.format != 0 || !matches!(img.size, 2 | 3) {
                    return Err(Fault::RspCommand(w0));
                }
                self.target = img;
            }
            0xfe => self.depth_base = Some((w1 & 0x03ff_ffff) as usize),
            0xfd | 0xf5 | 0xf4 | 0xf3 | 0xf2 | 0xf0 => self.textures.command(ram, w0, w1)?,
            0xfc => self.combine = Some(Mux::decode(w0, w1)),
            0xfb => self.environment = w1.to_be_bytes(),
            0xfa => {
                self.primitive = w1.to_be_bytes();
                self.prim_lod = w0 as u8;
            }
            0xf9 => self.blend = w1.to_be_bytes(),
            0xf8 => self.fog = w1.to_be_bytes(),
            0xf7 => self.fill = w1.to_be_bytes(),
            0xf6 => self.rectangle(ram, w0, w1, None)?,
            0xef => {
                self.high = w0 & 0xff_ffff;
                self.low = w1;
            }
            0xee => self.prim_z = (w1 >> 16) as u16,
            0xed => self.scissor = Rect::decode(w0, w1, false),
            0xe9 => self.full_sync = true,
            // Load, pipe and tile sync are barriers. All writes finish before
            // returning from the previous command in this synchronous backend.
            0xc0 | 0xe6..=0xe8 => {}
            0xe4 | 0xe5 => {
                self.rectangle(ram, w0, w1, Some(extra.ok_or(Fault::RspCommand(w0))?))?
            }
            _ => return Err(Fault::RspCommand(w0)),
        }
        Ok(())
    }

    fn cycle(&self) -> u32 {
        self.high >> 20 & 3
    }

    // Check every possible write in this draw before modifying the first pixel.
    fn clip(&self, ram: &[u8], rect: Rect, depth: bool) -> Result<Option<Rect>, Fault> {
        let img = self.target;
        if img.width == 0 {
            return Err(Fault::RspCommand(0xff00_0000));
        }
        let bounds = Rect {
            left: rect.left.max(self.scissor.left),
            top: rect.top.max(self.scissor.top),
            right: rect.right.min(self.scissor.right).min(img.width),
            bottom: rect.bottom.min(self.scissor.bottom),
        };
        if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
            return Ok(None);
        }
        // 10.2 scissor bounds cap a primitive at 1024 x 1024 samples.
        let pixels = (bounds.bottom - 1) * img.width + bounds.right;
        if img.base + pixels * self.bpp() > ram.len() {
            return Err(Fault::RspBounds(img.base as u32));
        }
        if depth
            && let Some(base) = self.depth_base
            && base + pixels * 2 > ram.len()
        {
            return Err(Fault::RspBounds(base as u32));
        }
        Ok(Some(bounds))
    }

    fn uses_texture(&self) -> bool {
        let Some([first, last]) = self.combine else {
            return true;
        };
        if self.cycle() == 2 {
            return true;
        }
        let previous = if self.cycle() == 1 {
            first.texture_inputs([false; 2])
        } else {
            [false; 2]
        };
        let [rgb, alpha] = last.texture_inputs(previous);
        rgb || alpha
    }

    fn bpp(&self) -> usize {
        if self.target.size == 2 { 2 } else { 4 }
    }

    fn rectangle(
        &self,
        ram: &mut [u8],
        w0: u32,
        w1: u32,
        extra: Option<(u32, u32)>,
    ) -> Result<(), Fault> {
        let cycle = self.cycle();
        let rect = Rect::decode(w1, w0, cycle >= 2);
        let depth = self.low & 4 != 0 && self.low & 0x30 != 0;
        let Some(bounds) = self.clip(ram, rect, depth)? else {
            return Ok(());
        };
        let bpp = self.bpp();
        let sample = extra.is_some() && self.uses_texture();
        let (st, slope) = extra.unwrap_or_default();
        let tile = (w1 >> 24 & 7) as usize;
        let s = (st >> 16) as i16 as f32 / 32.0;
        let t = st as i16 as f32 / 32.0;
        let ds = (slope >> 16) as i16 as f32 / if cycle == 2 { 4096.0 } else { 1024.0 };
        let dt = slope as i16 as f32 / 1024.0;
        for y in bounds.top..bounds.bottom {
            let start = y * self.target.width;
            if extra.is_none() && (cycle == 3 || self.combine.is_none()) {
                let addr = self.target.base + (start + bounds.left) * bpp;
                let end = self.target.base + (start + bounds.right) * bpp;
                let mut fill = self.fill;
                if bpp == 2 && addr & 2 != 0 {
                    fill.rotate_left(2);
                }
                let (words, half) = ram[addr..end].as_chunks_mut::<4>();
                words.fill(fill);
                half.copy_from_slice(&fill[..half.len()]);
                continue;
            }
            for x in bounds.left..bounds.right {
                let tex = if sample {
                    let (dx, dy) = ((x - rect.left) as f32, (y - rect.top) as f32);
                    let (u, v) = if w0 >> 24 == 0xe5 { (dy, dx) } else { (dx, dy) };
                    Some(
                        self.textures
                            .sample(tile, s + ds * u, t + dt * v, self.high)?,
                    )
                } else {
                    None
                };
                self.pixel(
                    ram,
                    start + x,
                    self.primitive,
                    tex,
                    depth.then_some(self.prim_z),
                );
            }
        }
        Ok(())
    }

    pub fn triangle(
        &mut self,
        ram: &mut [u8],
        v: [Vertex; 3],
        texture: Option<usize>,
        depth: bool,
    ) -> Result<(), Fault> {
        let [a, b, c] = v;
        if v.iter().any(|p| {
            ![p.x, p.y, p.z, p.inv_w, p.s, p.t]
                .iter()
                .all(|x| x.is_finite())
        }) {
            return Err(Fault::RspCommand(0xbf00_0000));
        }
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if !area.is_finite() {
            return Err(Fault::RspCommand(0xbf00_0000));
        }
        if area == 0.0 {
            return Ok(());
        }
        // Test at pixel centers. The upper bound is exclusive, including
        // when the viewport ends exactly at the end of installed RAM.
        let rect = Rect {
            left: a.x.min(b.x).min(c.x) as usize,
            top: a.y.min(b.y).min(c.y) as usize,
            right: (a.x.max(b.x).max(c.x) + 0.5) as usize,
            bottom: (a.y.max(b.y).max(c.y) + 0.5) as usize,
        };
        let depth = depth && self.low & 0x30 != 0;
        let Some(bounds) = self.clip(ram, rect, depth)? else {
            return Ok(());
        };
        let texture = texture.filter(|_| self.uses_texture());
        let inv = 1.0 / area;
        // Shared edges belong to only one primitive (top-left convention).
        let owns_edge = |u: Vertex, v: Vertex| {
            let (u, v) = if area < 0.0 { (v, u) } else { (u, v) };
            v.y < u.y || v.y == u.y && v.x > u.x
        };
        let (ab, bc, ca) = (owns_edge(a, b), owns_edge(b, c), owns_edge(c, a));
        for y in bounds.top..bounds.bottom {
            let dy = y as f32 + 0.5 - a.y;
            for x in bounds.left..bounds.right {
                let dx = x as f32 + 0.5 - a.x;
                let wb = (dx * (c.y - a.y) - dy * (c.x - a.x)) * inv;
                let wc = (dy * (b.x - a.x) - dx * (b.y - a.y)) * inv;
                let wa = 1.0 - wb - wc;
                if wa < 0.0
                    || wb < 0.0
                    || wc < 0.0
                    || (wa == 0.0 && !bc)
                    || (wb == 0.0 && !ca)
                    || (wc == 0.0 && !ab)
                {
                    continue;
                }
                let shade = core::array::from_fn(|i| {
                    (a.color[i] as f32 * wa + b.color[i] as f32 * wb + c.color[i] as f32 * wc + 0.5)
                        as u8
                });
                let z = if !depth {
                    None
                } else if self.low & 4 != 0 {
                    Some(self.prim_z)
                } else {
                    Some(((a.z * wa + b.z * wb + c.z * wc) * 65535.0) as u16)
                };
                let tex = if let Some(tile) = texture {
                    let (p, q, r) = if self.high & (1 << 19) != 0 {
                        let (u, v, w) = (a.inv_w * wa, b.inv_w * wb, c.inv_w * wc);
                        if u + v + w == 0.0 {
                            continue;
                        }
                        let iw = 1.0 / (u + v + w);
                        (u * iw, v * iw, w * iw)
                    } else {
                        (wa, wb, wc)
                    };
                    let s = a.s * p + b.s * q + c.s * r;
                    let t = a.t * p + b.t * q + c.t * r;
                    Some(self.textures.sample(tile, s, t, self.high)?)
                } else {
                    None
                };
                self.pixel(ram, y * self.target.width + x, shade, tex, z);
            }
        }
        self.triangles = self.triangles.wrapping_add(1);
        Ok(())
    }

    fn pixel(
        &self,
        ram: &mut [u8],
        index: usize,
        shade: Color,
        texture: Option<Color>,
        z: Option<u16>,
    ) {
        let mut color = self.shade(shade, texture);
        if self.low & 3 != 0 && color[3] < self.blend[3] {
            return;
        }
        if let (Some(base), Some(z)) = (self.depth_base, z) {
            let p = base + index * 2;
            if self.low & 0x10 != 0 && z > u16::from_be_bytes([ram[p], ram[p + 1]]) {
                return;
            }
            if self.low & 0x20 != 0 {
                ram[p..p + 2].copy_from_slice(&z.to_be_bytes());
            }
        }
        let addr = self.target.base + index * self.bpp();
        // G_RM_FOG_SHADE_A mixes the fog colour with the first cycle's
        // output, using the interpolated vertex alpha as fog amount.
        if self.cycle() == 1 && self.low & 0xcc00_0000 == 0xc800_0000 {
            let fog = u16::from(shade[3]);
            for (out, value) in color[..3].iter_mut().zip(self.fog) {
                *out = ((fog * u16::from(value) + (255 - fog) * u16::from(*out) + 127) / 255) as u8;
            }
        }
        if self.low & 0x4000 != 0 && color[3] < 255 {
            let old = if self.bpp() == 2 {
                rgba16(u16::from_be_bytes([ram[addr], ram[addr + 1]]))
            } else {
                [ram[addr], ram[addr + 1], ram[addr + 2], ram[addr + 3]]
            };
            let alpha = u16::from(color[3]);
            for i in 0..3 {
                color[i] = ((alpha * u16::from(color[i]) + (255 - alpha) * u16::from(old[i]) + 127)
                    / 255) as u8;
            }
        }
        if self.bpp() == 2 {
            ram[addr..addr + 2].copy_from_slice(&packed(color).to_be_bytes());
        } else {
            ram[addr..addr + 4].copy_from_slice(&color);
        }
    }

    fn shade(&self, shade: Color, tex: Option<Color>) -> Color {
        let Some(muxes) = self.combine else {
            return tex.unwrap_or(shade);
        };
        let tex = tex.unwrap_or([255; 4]);
        if self.cycle() == 2 {
            return tex;
        }
        let mut combined = [0; 4];
        // Single-cycle mode uses the second mux. Both texture slots refer
        // to the same selected tile until multi-tile sampling is supported.
        for mux in &muxes[usize::from(self.cycle() != 1)..] {
            let [a, b, c, d, aa, ab, ac, ad] = mux.0;
            if c == 31 && ac == 7 && d == ad {
                combined = match d {
                    0 => combined,
                    1 | 2 => tex,
                    3 => self.primitive,
                    4 => shade,
                    5 => self.environment,
                    6 => [255; 4],
                    _ => [0; 4],
                };
                continue;
            }
            let input = |id: u32, ch: usize| -> i32 {
                match id {
                    0 => combined[ch] as i32,
                    1 | 2 => tex[ch] as i32,
                    3 => self.primitive[ch] as i32,
                    4 => shade[ch] as i32,
                    5 => self.environment[ch] as i32,
                    6 => 255,
                    _ => 0,
                }
            };
            let mix =
                |a: i32, b: i32, c: i32, d: i32| (((a - b) * c) / 255 + d).clamp(0, 255) as u8;
            combined = core::array::from_fn(|i| {
                if i == 3 {
                    let k = match ac {
                        0 | 6 => self.prim_lod as i32,
                        _ => input(ac, 3),
                    };
                    mix(input(aa, 3), input(ab, 3), k, input(ad, 3))
                } else {
                    let k = match c {
                        7..=12 => input(c - 7, 3),
                        13 | 14 => self.prim_lod as i32,
                        _ => input(c, i),
                    };
                    mix(input(a, i), input(b, i), k, input(d, i))
                }
            });
        }
        combined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(dp: &mut Rdp, ram: &mut [u8], pairs: &[(u32, u32)]) {
        for &(a, b) in pairs {
            dp.command(ram, a, b, None).unwrap();
        }
    }

    fn xy(x: u32, y: u32) -> u32 {
        x << 14 | y << 2
    }

    fn vertex(x: f32, y: f32) -> Vertex {
        Vertex {
            x,
            y,
            color: [255, 0, 0, 255],
            inv_w: 1.,
            ..Vertex::default()
        }
    }

    #[test]
    fn fill16_respects_odd_start_scissor_and_inclusive_far_edge() {
        let mut dp = Rdp::default();
        let mut ram = [0; 32];
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff10_0003, 0),
                (0xef30_0000, 0),
                (0xed00_0000 | xy(1, 1), xy(3, 2)),
                (0xf700_0000, 0xf801_07c1),
                (0xf600_0000 | xy(2, 3), 0),
                (0xe600_0000, 0),
                (0xe700_0000, 0),
                (0xe800_0000, 0),
            ],
        );
        assert!(!dp.full_sync);
        dp.command(&mut ram, 0xe900_0000, 0, None).unwrap();
        assert!(dp.full_sync);
        let mut expected = [0; 32];
        expected[10..14].copy_from_slice(&[7, 193, 248, 1]);
        assert_eq!(ram, expected);
    }

    #[test]
    fn fill32_and_rejected_overrun_are_atomic() {
        let mut dp = Rdp::default();
        let mut ram = [0; 8];
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff18_0001, 0),
                (0xef30_0000, 0),
                (0xf700_0000, 0x1122_3344),
                (0xf600_0000 | xy(1, 0), 0),
            ],
        );
        assert_eq!(ram, [17, 34, 51, 68, 17, 34, 51, 68]);
        let before = ram;
        dp.command(&mut ram, 0xf700_0000, 0, None).unwrap();
        assert_eq!(
            dp.command(&mut ram, 0xf600_0000 | xy(1, 1), 0, None),
            Err(Fault::RspBounds(0))
        );
        assert_eq!(ram, before);
        for w in [0xe400_0000, 0xe500_0000, 0x0100_0000, 0xff00_0001] {
            assert_eq!(dp.command(&mut ram, w, 0, None), Err(Fault::RspCommand(w)));
        }
    }

    #[test]
    fn copy_rectangle_reads_loaded_block_after_rdram_changes() {
        let mut dp = Rdp::default();
        let mut ram = [0; 32];
        let source = [0xf8, 1, 7, 193, 0, 63, 0, 1, 0, 63, 0, 1, 0xf8, 1, 7, 193];
        ram[16..].copy_from_slice(&source);
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff10_0003, 0),
                (0xef20_0000, 0),
                (0xfd10_0003, 16),
                (0xf510_0000, 7 << 24),
                (0xf300_0000, 7 << 24 | 7 << 12 | 2048),
                (0xf510_0200, 0),
                (0xf200_0000, xy(3, 1)),
            ],
        );
        ram[16..].fill(0);
        dp.command(&mut ram, 0xe400_0000 | xy(3, 1), 0, Some((0, 0x1000_0400)))
            .unwrap();
        assert_eq!(&ram[..16], &source);
    }

    #[test]
    fn ci4_palette_and_mirror_select_the_expected_texel() {
        let mut dp = Rdp::default();
        let mut ram = [0; 32];
        ram[16..20].copy_from_slice(&[0xf8, 1, 7, 193]);
        ram[20] = 0x01;
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff10_0003, 0),
                (0xef20_8000, 0),
                (0xfd10_0001, 16),
                (0xf510_0100, 7 << 24),
                (0xf000_0000, 7 << 24 | xy(1, 0)),
                (0xfd40_0001, 20),
                (0xf540_0200, 0x110),
                (0xf400_0000, xy(1, 0)),
            ],
        );
        dp.command(&mut ram, 0xe400_0000 | xy(3, 0), 0, Some((0, 0x1000_0400)))
            .unwrap();
        assert_eq!(&ram[..8], &[0xf8, 1, 7, 193, 7, 193, 0xf8, 1]);
    }

    #[test]
    fn rgba32_texrect_flip_and_bounds() {
        let mut dp = Rdp::default();
        let mut ram = [0; 24];
        ram[16..].copy_from_slice(&[10, 20, 30, 40, 50, 60, 70, 80]);
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff18_0000, 0),
                (0xfd18_0001, 16),
                (0xf518_0200, 0),
                (0xf400_0000, xy(1, 0)),
            ],
        );
        dp.command(&mut ram, 0xe500_0000 | xy(1, 2), 0, Some((0, 0x0400_0400)))
            .unwrap();
        assert_eq!(&ram[..8], &ram[16..]);
        assert_eq!(
            dp.command(&mut ram, 0xf400_0000, xy(2, 0), None),
            Err(Fault::RspBounds(16))
        );
        assert!(
            dp.command(&mut ram, 0xf400_0000, xy(1023, 1023), None)
                .is_err()
        );
    }

    #[test]
    fn triangle_interpolates_color_and_rejects_farther_fragments() {
        let mut dp = Rdp::default();
        let mut ram = [255; 96];
        send(
            &mut dp,
            &mut ram,
            &[(0xff18_0003, 0), (0xfe00_0000, 64), (0xef00_0000, 0x30)],
        );
        let mut vertices = [vertex(0., 0.), vertex(4., 0.), vertex(0., 4.)];
        vertices[1].color = [0, 255, 0, 255];
        vertices[2].color = [0, 0, 255, 255];
        dp.triangle(&mut ram, vertices, None, true).unwrap();
        assert_eq!(&ram[..4], &[191, 32, 32, 255]);
        assert_eq!(&ram[64..66], &[0, 0]);
        let before = ram;
        vertices.fill_with(|| vertex(0., 0.));
        vertices[1].y = 4.;
        vertices[2].x = 4.;
        for v in &mut vertices {
            v.z = 0.5;
        }
        dp.triangle(&mut ram, vertices, None, true).unwrap();
        assert_eq!(ram, before);
        assert_eq!(dp.triangles, 2);
        vertices[1].x = f32::NAN;
        assert!(dp.triangle(&mut ram, vertices, None, true).is_err());
    }

    #[test]
    fn texture_intensity_modulates_vertex_color_with_mux() {
        let mut dp = Rdp::default();
        let mut ram = [0; 80];
        ram[64] = 128;
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff18_0003, 0),
                (0xfd88_0000, 64),
                (0xf588_0200, 0),
                (0xf400_0000, 0),
                (0xfc00_0024, 0x0f00_01fc), // RGB = (texel0 - 0) * shade + 0, A = shade
            ],
        );
        let vertices = [vertex(0., 0.), vertex(4., 0.), vertex(0., 4.)];
        dp.triangle(&mut ram, vertices, Some(0), false).unwrap();
        assert_eq!(&ram[..4], &[128, 0, 0, 255]);
        assert!(dp.triangle(&mut ram, vertices, Some(8), false).is_err());
    }

    #[test]
    fn shade_only_ignores_enabled_but_uninitialized_tile() {
        let mut dp = Rdp::default();
        let mut ram = [0; 64];
        send(
            &mut dp,
            &mut ram,
            &[
                (0xff18_0003, 0),
                (0xef00_2000, 0x0050_2048),
                (0xfcff_ffff, 0xfffe_793c),
            ],
        );
        let vertices = [vertex(0., 0.), vertex(4., 0.), vertex(0., 4.)];
        dp.triangle(&mut ram, vertices, Some(0), false).unwrap();
        assert_eq!(&ram[..4], &[255, 0, 0, 255]);
        // TEXEL0_ALPHA alone must still force an actual sample.
        dp.command(&mut ram, 0xfcff_ffff, 0xfffe_7939, None)
            .unwrap();
        assert_eq!(
            dp.triangle(&mut ram, vertices, Some(0), false),
            Err(Fault::RspCommand(0xf500_0000))
        );
    }

    #[test]
    fn three_point_filter_uses_both_halves_and_respects_copy_mode() {
        let mut dp = Rdp::default();
        let mut ram = [0, 64, 128, 255];
        // A 2x2 I8 tile, one 64-bit word per TMEM row.
        send(
            &mut dp,
            &mut ram,
            &[(0xfd88_0001, 0), (0xf588_0200, 0), (0xf400_0000, xy(1, 1))],
        );
        let sample = |s, t, mode| dp.textures.sample(0, s, t, mode).unwrap()[0];
        assert_eq!(sample(0.25, 0.25, 0x2000), 48);
        assert_eq!(sample(0.75, 0.75, 0x2000), 176);
        assert_eq!(sample(0.5, 0.5, 0x2000), 96);
        assert_eq!(sample(-0.5, 0.5, 0x2000), 64);
        assert_eq!(sample(0.75, 0.75, 0), 0);
        assert_eq!(sample(0.75, 0.75, 0x20_2000), 0);
    }

    #[test]
    fn shared_diagonal_is_blended_exactly_once() {
        let mut dp = Rdp::default();
        let mut ram = [0; 64];
        send(
            &mut dp,
            &mut ram,
            &[(0xff18_0003, 0), (0xef00_0000, 0x4000)],
        );
        let [a, b, c, d] = [
            vertex(0., 0.),
            vertex(4., 0.),
            vertex(0., 4.),
            vertex(4., 4.),
        ]
        .map(|v| Vertex {
            color: [255, 0, 0, 128],
            ..v
        });
        dp.triangle(&mut ram, [a, b, c], None, false).unwrap();
        dp.triangle(&mut ram, [d, c, b], None, false).unwrap();
        for p in ram.as_chunks::<4>().0 {
            assert_eq!(p, &[128, 0, 0, 128]);
        }
    }
}
