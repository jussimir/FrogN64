//! TMEM is addressed in 64-bit words. Odd lines swap the two 32-bit halves.
//! Keep a real snapshot so later changes to RDRAM do not alter loaded tiles.
use super::{Color, Image, rgba16};
use crate::Fault;

#[derive(Clone, Copy, Default)]
struct Axis {
    lo: i32,
    hi: i32,
    shift: u8,
    mask: u8,
    mirror: bool,
    clamp: bool,
}

impl Axis {
    fn configure(&mut self, bits: u32) {
        self.shift = (bits & 15) as u8;
        self.mask = ((bits >> 4) & 15) as u8;
        self.mirror = bits & 256 != 0;
        self.clamp = bits & 512 != 0;
    }

    // Texture coordinates are in texels. Tile endpoints are unsigned 10.2.
    fn local(self, p: f32) -> (i32, i32) {
        let shifted = if self.shift <= 10 {
            p / (1 << self.shift) as f32
        } else {
            p * (1 << (16 - self.shift)) as f32
        };
        let local = shifted - self.lo as f32 * 0.25;
        let mut n = local as i32;
        n = n.saturating_sub(i32::from(local < n as f32));
        (n, ((local - n as f32) * 32.0).clamp(0.0, 31.0) as i32)
    }

    fn coordinate(self, mut n: i32) -> usize {
        if self.clamp || self.mask == 0 {
            n = n.clamp(0, ((self.hi - self.lo) >> 2).max(0));
        }
        if self.mask != 0 {
            let span = 1 << self.mask;
            if self.mirror && n & span != 0 {
                n = !n;
            }
            n &= span - 1;
        }
        n as usize
    }
}

#[derive(Clone, Copy, Default)]
struct Tile {
    base: usize,
    line: usize,
    format: u8,
    size: u8,
    palette: u8,
    s: Axis,
    t: Axis,
}

pub(super) struct Textures {
    image: Image,
    tiles: [Tile; 8],
    data: [u8; 4096],
}

impl Default for Textures {
    fn default() -> Self {
        Self {
            image: Image::default(),
            tiles: [Tile::default(); 8],
            data: [0; 4096],
        }
    }
}

impl Textures {
    pub fn command(&mut self, ram: &[u8], w0: u32, w1: u32) -> Result<(), Fault> {
        let op = w0 >> 24;
        let tile = &mut self.tiles[(w1 >> 24 & 7) as usize];
        match op {
            0xfd => self.image = Image::new(w0, w1),
            0xf5 => {
                tile.format = (w0 >> 21 & 7) as u8;
                tile.size = (w0 >> 19 & 3) as u8;
                tile.line = (w0 >> 9 & 511) as usize * 8;
                tile.base = (w0 & 511) as usize * 8;
                tile.palette = (w1 >> 20 & 15) as u8;
                tile.s.configure(w1);
                tile.t.configure(w1 >> 10);
            }
            0xf2 | 0xf3 | 0xf4 | 0xf0 => {
                tile.s.lo = (w0 >> 12 & 4095) as i32;
                tile.t.lo = (w0 & 4095) as i32;
                tile.s.hi = (w1 >> 12 & 4095) as i32;
                tile.t.hi = (w1 & 4095) as i32;
                if op == 0xf2 {
                    return Ok(());
                }
                let tile = *tile;
                self.load(ram, tile, w0)?;
            }
            _ => return Err(Fault::RspCommand(w0)),
        }
        Ok(())
    }

    fn load(&mut self, ram: &[u8], tile: Tile, w0: u32) -> Result<(), Fault> {
        let img = self.image;
        let block = w0 >> 24 == 0xf3;
        let palette = w0 >> 24 == 0xf0;
        if img.width == 0 || (!block && (tile.s.hi < tile.s.lo || tile.t.hi < tile.t.lo)) {
            return Err(Fault::RspCommand(w0));
        }
        let x = tile.s.lo as usize >> 2;
        let y = tile.t.lo as usize >> 2;
        let (width, height) = if block {
            (tile.s.hi as usize + 1, 1)
        } else {
            (
                (tile.s.hi as usize >> 2) + 1 - x,
                (tile.t.hi as usize >> 2) + 1 - y,
            )
        };
        let bits = 4 << img.size;
        let row_bytes = (width * bits).div_ceil(8);
        let count = width * height;
        if row_bytes * height > 4096 || (palette && (img.size != 2 || count > 256)) {
            return Err(Fault::RspCommand(w0));
        }
        let start = y * img.width + x;
        let end = start + (height - 1) * img.width + width;
        let src = ram
            .get(img.base..img.base + (end * bits).div_ceil(8))
            .ok_or(Fault::RspBounds(img.base as u32))?;
        for row in 0..height {
            let first = (start + row * img.width) * bits;
            let base = tile.base + row * tile.line;
            if palette {
                for i in 0..width {
                    let pos = first / 8 + 2 * i;
                    let addr = (tile.base + (row * width + i) * 8) & 4095;
                    for slot in self.data[addr..addr + 8].as_chunks_mut::<2>().0 {
                        slot.copy_from_slice(&src[pos..pos + 2]);
                    }
                }
                continue;
            }
            for i in 0..row_bytes {
                let line = if block {
                    ((i >> 3) * tile.t.hi as usize) >> 11
                } else {
                    row
                };
                let swap = (line & 1) * 4;
                let addr = if img.size == 3 {
                    // RGBA32 stores RG and BA in separate 2 KiB banks.
                    ((base + (i / 4) * 2 + (i & 1)) & 2047) + ((i & 2) << 10)
                } else {
                    (base + i) & 4095
                };
                let pos = first / 8 + i;
                let value = if first & 4 == 0 {
                    src[pos]
                } else {
                    (src[pos] << 4) | (src.get(pos + 1).copied().unwrap_or(0) >> 4)
                };
                self.data[addr ^ swap] = value;
            }
        }
        Ok(())
    }

    pub fn sample(&self, index: usize, s: f32, t: f32, mode: u32) -> Result<Color, Fault> {
        let tile = self
            .tiles
            .get(index)
            .ok_or(Fault::RspBounds(index as u32))?;
        let (x, fx) = tile.s.local(s);
        let (y, fy) = tile.t.local(t);
        let at = |u, v| self.fetch(tile, u, v, mode >> 14 & 3);
        if mode & 0x2000 == 0 || mode >> 20 & 3 >= 2 || fx | fy == 0 {
            return at(x, y);
        }
        // The RDP filters three texels from one half of the 2x2 footprint.
        // Coordinates have five fractional bits. Apply clamp, mask and
        // mirror independently to each tap, including the neighbouring row.
        let right = x.saturating_add(1);
        let down = y.saturating_add(1);
        let (a, b, c, u, v) = if fx + fy < 32 {
            (at(x, y)?, at(right, y)?, at(x, down)?, fx, fy)
        } else {
            (
                at(right, down)?,
                at(x, down)?,
                at(right, y)?,
                32 - fx,
                32 - fy,
            )
        };
        Ok(core::array::from_fn(|i| {
            ((a[i] as i32 * (32 - u - v) + b[i] as i32 * u + c[i] as i32 * v + 16) >> 5) as u8
        }))
    }

    #[inline]
    fn fetch(&self, tile: &Tile, s: i32, t: i32, tlut: u32) -> Result<Color, Fault> {
        let x = tile.s.coordinate(s);
        let y = tile.t.coordinate(t);
        let offset = (x << tile.size.min(2)) / 2;
        let addr = ((tile.base + y * tile.line + offset) ^ ((y & 1) * 4)) & 4095;
        let v = self.data[addr];
        let nibble = if x & 1 == 0 { v >> 4 } else { v & 15 };
        let half = |pos| u16::from_be_bytes([self.data[pos], self.data[pos + 1]]);
        let color = match (tile.format, tile.size) {
            (0, 2) => rgba16(half(addr)),
            (0, 3) => {
                let a = addr & 2047;
                [
                    self.data[a],
                    self.data[a + 1],
                    self.data[a + 2048],
                    self.data[a + 2049],
                ]
            }
            // Small RGBA texels use their byte as an index only when
            // palette lookup is enabled. Otherwise the RDP replicates
            // the intensity into all four channels, including alpha.
            (0, 1) if tlut < 2 => [v; 4],
            (0 | 2, 0 | 1) if tlut >= 2 || tile.format == 2 => {
                let id = if tile.size == 0 {
                    tile.palette * 16 + nibble
                } else {
                    v
                };
                let entry = 2048 + id as usize * 8;
                if tlut == 3 {
                    let i = self.data[entry];
                    [i, i, i, self.data[entry + 1]]
                } else {
                    rgba16(half(entry))
                }
            }
            (3, 0) => {
                let i = ((nibble >> 1) as u16 * 255 / 7) as u8;
                [i, i, i, (nibble & 1) * 255]
            }
            (3, 1) => {
                let i = (v >> 4) * 17;
                [i, i, i, (v & 15) * 17]
            }
            (3, 2) => [v, v, v, self.data[addr + 1]],
            (4, 0) => [nibble * 17; 4],
            (4, 1) => [v; 4],
            _ => {
                return Err(Fault::RspCommand(
                    0xf500_0000 | (tile.format as u32) << 21 | (tile.size as u32) << 19,
                ));
            }
        };
        Ok(color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba8_with_zero_dxt_reads_pre_swapped_odd_lines_and_honors_tlut() {
        let mut tex = Textures::default();
        let ram = [
            0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 8, 9, 10, 11, 0xf8, 1,
        ];
        for (w0, w1) in [
            (0xfd10_0000, 0),
            (0xf510_0000, 7 << 24),
            (0xf300_0000, 7 << 24 | 7 << 12),
            (0xf508_0200, 0),
            (0xf200_0000, 7 << 14 | 1 << 2),
            (0xfd10_0000, 16),
            (0xf510_0100, 7 << 24),
            (0xf000_0000, 7 << 24),
        ] {
            tex.command(&ram, w0, w1).unwrap();
        }
        for x in 0..8 {
            assert_eq!(tex.sample(0, x as f32, 1., 0).unwrap(), [x + 8; 4]);
        }
        assert_eq!(tex.sample(0, 0., 0., 0).unwrap(), [0; 4]);
        assert_eq!(tex.sample(0, 0., 0., 2 << 14).unwrap(), [255, 0, 0, 255]);
    }
}
