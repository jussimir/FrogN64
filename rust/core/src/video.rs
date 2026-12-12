//! VI scanout of linear RGBA buffers, without RDP rendering or VI filters.
#[derive(Default)]
pub(crate) struct Video {
    pub regs: [u32; 14],
    cycles: u32,
    pub fields: u64,
}

#[derive(Clone, Copy)]
pub struct Frame<'a> {
    width: usize,
    height: usize,
    data: &'a [u8],
    bytes: usize,
}

impl Video {
    #[inline]
    pub fn until_scanline(&self) -> u32 {
        5964 - self.cycles
    }

    /// Approximation for non-interlaced output. A scanline advances CURRENT by
    /// two half-lines. Use guest cycles, independent of the host render cadence.
    #[inline]
    pub fn advance(&mut self, steps: u32) -> bool {
        debug_assert!(steps <= self.until_scanline());
        self.cycles += steps;
        // Nominal NTSC timing at one CPU cycle per retired instruction.
        if self.cycles < 5964 {
            return false;
        }
        self.cycles = 0;
        let half_lines = self.regs[6] & 0x3ff;
        if half_lines < 2 {
            return false;
        }
        let line = self.regs[4] + 2;
        self.regs[4] = if line >= half_lines {
            self.fields = self.fields.wrapping_add(1);
            0
        } else {
            line
        };
        self.regs[4] == (self.regs[3] & 0x3ff)
    }

    pub fn frame<'a>(&self, ram: &'a [u8]) -> Option<Frame<'a>> {
        // With an active scan clock, equal H_START and H_END blank the VI.
        // A flat framebuffer without programmed sync timings is still supported.
        let h = self.regs[9];
        if self.regs[6] & 0x3ff >= 2 && (h >> 16) & 0x3ff >= h & 0x3ff {
            return None;
        }
        let bytes = match self.regs[0] & 3 {
            2 => 2,
            3 => 4,
            _ => return None,
        };
        let origin = (self.regs[1] & 0xff_ffff) as usize;
        let width = (self.regs[2] & 0xfff) as usize;
        let vstart = (self.regs[10] >> 16) & 0x3ff;
        let vend = self.regs[10] & 0x3ff;
        let scale = self.regs[13] & 0xfff;
        let height = if self.regs[10] == 0 || scale == 0 {
            width * 3 / 4
        } else {
            (vend.checked_sub(vstart)? * scale / 2048) as usize
        };
        if width == 0 || height == 0 {
            return None;
        }
        let data = ram.get(origin..origin + width * height * bytes)?;
        Some(Frame {
            width,
            height,
            data,
            bytes,
        })
    }
}

impl Frame<'_> {
    pub fn width(&self) -> usize {
        self.width
    }
    pub fn height(&self) -> usize {
        self.height
    }

    /// AABBGGRR, ready for the PSP's little-endian 8888 framebuffer.
    pub fn pixel(&self, x: usize, y: usize) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y * self.width + x) * self.bytes;
        let p = &self.data[i..];
        Some(if self.bytes == 4 {
            u32::from_le_bytes([p[0], p[1], p[2], 255])
        } else {
            let color = u16::from_be_bytes([p[0], p[1]]) as u32;
            let expand = |v: u32| ((v & 31) << 3) | ((v & 31) >> 2);
            0xff00_0000 | expand(color >> 11) | expand(color >> 6) << 8 | expand(color >> 1) << 16
        })
    }
}

// The two halves of RGBA5551 contribute disjoint bits to the 8888 result.
// Two 1 KiB tables avoid a 128 KiB color table in the PSP data cache.
const fn component_lut(high: bool) -> [u32; 256] {
    let mut values = [0; 256];
    let mut i = 0;
    while i < 256 {
        let v = if high { (i as u32) << 8 } else { i as u32 };
        let mut c = 0xff00_0000;
        let mut ch = 0;
        while ch < 3 {
            let five = (v >> (11 - 5 * ch)) & 31;
            c |= ((five << 3) | (five >> 2)) << (8 * ch);
            ch += 1;
        }
        values[i] = c;
        i += 1;
    }
    values
}

static HIGH: [u32; 256] = component_lut(true);
static LOW: [u32; 256] = component_lut(false);

impl Frame<'_> {
    /// Convert one scanline. The caller precomputes source columns for its display.
    pub fn scaled_row(&self, y: usize, columns: &[usize], out: &mut [u32]) -> Option<()> {
        if y >= self.height || columns.len() != out.len() {
            return None;
        }
        let stride = self.width * self.bytes;
        let row = &self.data[y * stride..(y + 1) * stride];
        let dest = out.iter_mut().zip(columns);
        if self.bytes == 2 {
            let pixels = row.as_chunks::<2>().0;
            for (dst, &x) in dest {
                let &[hi, lo] = pixels.get(x)?;
                *dst = HIGH[hi as usize] | LOW[lo as usize];
            }
        } else {
            let pixels = row.as_chunks::<4>().0;
            for (dst, &x) in dest {
                *dst = u32::from_le_bytes(*pixels.get(x)?) | 0xff00_0000;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_blanking_hides_ram_without_stopping_the_vertical_scan() {
        let mut vi = Video::default();
        vi.regs[0] = 2;
        vi.regs[2] = 4;
        vi.regs[6] = 2;
        let data = [0xff; 24];
        assert!(vi.frame(&data).is_none());
        assert!(vi.advance(5964));
        assert_eq!(vi.fields, 1);
        vi.regs[9] = 0x006c_02ec;
        assert!(vi.frame(&data).is_some());
        vi.regs[9] = 0x006c_006c;
        assert!(vi.frame(&data).is_none());
    }

    #[test]
    fn scanline_equals_pixel_for_every_rgba5551_value() {
        let mut bytes = [0; 512];
        let columns = core::array::from_fn::<_, 256, _>(|i| 255 - i);
        let mut out = [0; 256];
        for hi in 0..=255u8 {
            for (lo, p) in bytes.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                *p = [hi, lo as u8];
            }
            let frame = Frame {
                width: 256,
                height: 1,
                data: &bytes,
                bytes: 2,
            };
            frame.scaled_row(0, &columns, &mut out).unwrap();
            for (x, &px) in out.iter().enumerate() {
                assert_eq!(frame.pixel(255 - x, 0), Some(px));
            }
        }
    }

    #[test]
    fn rgba8888_nonzero_row_and_invalid_coordinates() {
        let data = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 0, 4, 5, 6, 0];
        let frame = Frame {
            width: 2,
            height: 2,
            data: &data,
            bytes: 4,
        };
        let mut out = [0; 3];
        frame.scaled_row(1, &[1, 0, 1], &mut out).unwrap();
        assert_eq!(out, [0xff060504, 0xff030201, 0xff060504]);
        assert!(frame.scaled_row(1, &[2, 0, 1], &mut out).is_none());
        assert!(frame.scaled_row(2, &[1, 0, 1], &mut out).is_none());
        assert!(frame.scaled_row(1, &[1], &mut out).is_none());
    }
}
