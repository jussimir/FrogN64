//! RDP edge packets (SGI RDP Command Summary, tables 12–15).
//! Evaluate one sample at each pixel centre. The supplied edge slopes and
//! gradients are authoritative, even for trapezoids with parallel sides.
use super::*;

#[derive(Clone, Copy, Default)]
struct Gradient {
    initial: f32,
    dx: f32,
    de: f32,
    dy: f32,
}

fn fixed(word: u32) -> f32 {
    word as i32 as f32 * (1.0 / 65536.0)
}

impl Gradient {
    // RGBA and STW blocks put each pair of integer components in one
    // word, with the corresponding fractional bits four words later.
    fn split(block: &[u32], channel: usize) -> Self {
        let value = |pos: usize| {
            let k = pos + channel / 2;
            let (hi, lo) = (block[k], block[k + 4]);
            fixed(if channel & 1 == 0 {
                (hi & 0xffff_0000) | (lo >> 16)
            } else {
                (hi << 16) | (lo & 0xffff)
            })
        };
        Self {
            initial: value(0),
            dx: value(2),
            de: value(8),
            dy: value(10),
        }
    }

    fn row(self, delta_y: f32, delta_x: f32) -> f32 {
        self.initial + self.de * delta_y + self.dx * delta_x + self.dy * 0.5
    }
}

// Y is signed 11.2, independent of the tile and opcode in the upper bits.
fn quarter(word: u32) -> i32 {
    ((word << 18) as i32) >> 18
}

impl Rdp {
    pub(crate) fn edge_triangle(&mut self, ram: &mut [u8], words: &[u32]) -> Result<(), Fault> {
        let cmd = words.first().copied().ok_or(Fault::RspCommand(0))?;
        let op = cmd >> 24;
        let shade = op & 4 != 0;
        let texture = op & 2 != 0;
        let z = op & 1 != 0;
        let uv = 8 + 16 * usize::from(shade);
        let depth = uv + 16 * usize::from(texture);
        if !(0xc8..=0xcf).contains(&op) || words.len() != edge_words(cmd) {
            return Err(Fault::RspCommand(cmd));
        }
        let (yh, ym, yl) = (quarter(words[1]), quarter(words[1] >> 16), quarter(cmd));
        let first_y = ((yh + 1) >> 2).max(0) as usize;
        let last_y = ((yl + 1) >> 2).max(0) as usize;
        let use_depth = (z || self.low & 4 != 0) && self.low & 0x30 != 0;
        let Some(bounds) = self.clip(
            ram,
            Rect {
                top: first_y,
                bottom: last_y,
                ..Rect::default()
            },
            use_depth,
        )?
        else {
            return Ok(());
        };
        let major_left = cmd & (1 << 23) != 0;
        let tile = ((cmd >> 16) & 7) as usize;
        let sample = texture && self.uses_texture();
        let perspective = self.high & (1 << 19) != 0;
        let (xl, dl) = (fixed(words[2]), fixed(words[3]));
        let (xh, dh) = (fixed(words[4]), fixed(words[5]));
        let (xm, dm) = (fixed(words[6]), fixed(words[7]));
        let mut grad = [Gradient::default(); 8];
        if shade {
            for (i, g) in grad[..4].iter_mut().enumerate() {
                *g = Gradient::split(&words[8..], i);
            }
        }
        if sample {
            for (i, g) in grad[4..7].iter_mut().enumerate() {
                *g = Gradient::split(&words[uv..], i);
            }
        }
        if z {
            grad[7] = Gradient {
                initial: fixed(words[depth]),
                dx: fixed(words[depth + 1]),
                de: fixed(words[depth + 2]),
                dy: fixed(words[depth + 3]),
            };
        }
        let mut drawn = false;
        for y in bounds.top..bounds.bottom {
            // XH and XM start on the scanline containing YH. XL starts
            // at the actual quarter-pixel switch to the lower minor edge.
            let dy = y as f32 - (yh >> 2) as f32;
            let anchor = xh + dh * dy;
            let major = anchor + dh * 0.5;
            let minor = if (y as i32) * 4 + 2 < ym {
                xm + dm * (dy + 0.5)
            } else {
                xl + dl * (y as f32 + 0.5 - ym as f32 * 0.25)
            };
            let (left, right) = if major_left {
                (major, minor)
            } else {
                (minor, major)
            };
            // Include the left edge, exclude the right, even on a tie.
            let edge = |v: f32| {
                let adjusted = v - 0.5;
                let whole = adjusted as usize;
                whole + usize::from(adjusted > whole as f32)
            };
            let start = edge(left).max(bounds.left);
            let end = edge(right).min(bounds.right);
            if start >= end {
                continue;
            }
            drawn = true;
            let mut value = grad.map(|g| g.row(dy, start as f32 + 0.5 - anchor));
            for x in start..end {
                let index = y * self.target.width + x;
                if self.cycle() == 3 {
                    let n = self.bpp();
                    let at = self.target.base + index * n;
                    let half = if n == 2 { at & 2 } else { 0 };
                    ram[at..at + n].copy_from_slice(&self.fill[half..half + n]);
                    continue;
                }
                let color = if shade {
                    core::array::from_fn(|i| (value[i] + 0.5) as u8)
                } else {
                    self.primitive
                };
                let texel = if sample {
                    // S and T are in 1/32 texel units. Perspective mode
                    // divides by W normalized to 0x8000 before sampling.
                    let scale = if perspective {
                        1024.0 / value[6].max(1.0)
                    } else {
                        1.0 / 32.0
                    };
                    Some(self.textures.sample(
                        tile,
                        value[4] * scale,
                        value[5] * scale,
                        self.high,
                    )?)
                } else {
                    None
                };
                let z = if !use_depth {
                    None
                } else if self.low & 4 != 0 {
                    Some(self.prim_z)
                } else {
                    Some((value[7] * 2.0) as u16)
                };
                self.pixel(ram, index, color, texel, z);
                for (v, g) in value.iter_mut().zip(&grad) {
                    *v += g.dx;
                }
            }
        }
        if drawn {
            self.triangles = self.triangles.wrapping_add(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(ram: &mut [u8], commands: &[(u32, u32)]) -> Rdp {
        let mut dp = Rdp::default();
        for &(a, b) in commands {
            dp.command(ram, a, b, None).unwrap();
        }
        dp
    }

    #[test]
    fn right_major_ce_uses_rgba_stw_and_selected_tile() {
        let mut ram = [0; 20];
        ram[16..].copy_from_slice(&[3, 16, 64, 128]);
        let mut dp = setup(
            &mut ram,
            &[
                (0xff18_0001, 0),
                (0xef08_0000, 0),
                (0xfd88_0001, 16),
                (0xf588_0200, 3 << 24),
                (0xf400_0000, 3 << 24 | 4 << 12 | 4),
                (0xfc00_0024, 0x0f00_01fc),
            ],
        );
        let mut packet = [0; 40];
        // Right major vertical edge at x=2 and parallel left minor at x=0.
        packet[0] = 0xce03_0008;
        packet[1] = 8 << 16;
        packet[4] = 2 << 16;
        packet[8] = 0x00ff_00ff;
        packet[9] = 0x00ff_00ff;
        // S=32 at right edge, dS/dX=16, dT/dE=dT/dY=16, W=0.5.
        packet[24] = 32 << 16;
        packet[25] = 0x4000_0000;
        packet[26] = 16 << 16;
        packet[32] = 16;
        packet[34] = 16;
        dp.edge_triangle(&mut ram, &packet).unwrap();
        for (pixel, n) in ram[..16].as_chunks::<4>().0.iter().zip([3, 16, 64, 128]) {
            assert_eq!(pixel, &[n, n, n, 255]);
        }
        assert_eq!(dp.triangles, 1);
    }

    #[test]
    fn left_major_switches_minor_edges_and_interpolates_signed_gradients() {
        let mut ram = [0; 64];
        let mut dp = setup(&mut ram, &[(0xff18_0003, 0)]);
        let mut packet = [0; 24];
        packet[0] = 0xcc80_0010;
        packet[1] = 8 << 16;
        packet[2] = 3 << 16;
        packet[3] = 0xffff_0000;
        packet[6] = 1 << 16;
        packet[7] = 1 << 16;
        packet[8] = 12;
        packet[9] = 0x0002_00ff;
        packet[10] = 2 << 16;
        packet[13] = 0x8000_0000;
        packet[16] = 0xfffe;
        packet[18] = 0xfffe;
        dp.edge_triangle(&mut ram, &packet).unwrap();
        for (y, count) in [1, 2, 2, 1].into_iter().enumerate() {
            for x in 0..4 {
                let expected = if x < count {
                    [1 + 2 * x as u8, 11 - 2 * y as u8, 3, 255]
                } else {
                    [0; 4]
                };
                assert_eq!(&ram[16 * y + 4 * x..16 * y + 4 * x + 4], &expected);
            }
        }
    }

    #[test]
    fn fill_clips_signed_coordinates_and_respects_16_bit_halves() {
        let mut ram = [0; 16];
        let mut dp = setup(
            &mut ram,
            &[
                (0xff10_0003, 0),
                (0xef30_0000, 0),
                (0xf700_0000, 0x1122_3344),
                (0xed00_4000, 3 << 14 | 2 << 2),
            ],
        );
        let packet = [0xc800_0007, 0x0007_3ffc, 0, 0, 4 << 16, 0, 0xffff_0000, 0];
        dp.edge_triangle(&mut ram, &packet).unwrap();
        for row in ram.as_chunks::<8>().0 {
            assert_eq!(row, &[0, 0, 0x33, 0x44, 0x11, 0x22, 0, 0]);
        }
    }

    #[test]
    fn z_buffer_and_validation_before_writes() {
        let mut ram = [0xff; 6];
        let mut dp = setup(
            &mut ram,
            &[
                (0xff18_0000, 0),
                (0xfe00_0000, 4),
                (0xef00_0000, 0x30),
                (0xfa00_0000, 0xdead_beef),
            ],
        );
        let mut packet = [
            0xc900_0004,
            4 << 16,
            0,
            0,
            1 << 16,
            0,
            0,
            0,
            0x1234_0000,
            0,
            0,
            0,
        ];
        assert_eq!(
            dp.edge_triangle(&mut ram[..5], &packet),
            Err(Fault::RspBounds(4))
        );
        assert_eq!(ram, [255; 6]);
        dp.edge_triangle(&mut ram, &packet).unwrap();
        assert_eq!(ram, [0xde, 0xad, 0xbe, 0xef, 0x24, 0x68]);
        dp.command(&mut ram, 0xfa00_0000, 0, None).unwrap();
        packet[8] = 0x4567_0000;
        dp.edge_triangle(&mut ram, &packet).unwrap();
        assert_eq!(ram, [0xde, 0xad, 0xbe, 0xef, 0x24, 0x68]);
    }

    #[test]
    fn rejects_short_long_and_non_triangle_packets() {
        let mut ram = [0; 8];
        let mut dp = setup(&mut ram, &[(0xff10_0000, 0)]);
        let mut buf = [0; 45];
        for op in 0xc8..=0xcf {
            buf[0] = op << 24;
            let len = edge_words(buf[0]);
            for n in [0, 1, len - 1, len + 1] {
                assert!(matches!(
                    dp.edge_triangle(&mut ram, &buf[..n]),
                    Err(Fault::RspCommand(_))
                ));
            }
            dp.edge_triangle(&mut ram, &buf[..len]).unwrap();
        }
        assert!(dp.edge_triangle(&mut ram, &[0; 8]).is_err());
        assert_eq!(dp.triangles, 0);
    }
}
