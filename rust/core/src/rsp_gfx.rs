//! Bounded Fast3D-family display list interpreter. Word formats follow the
//! Nintendo 64 GBI command definitions (gbi.h), including F3DEX2's new opcodes.
use crate::{
    Fault,
    rdp::{MAX_EDGE_WORDS, Rdp, edge_words},
    rsp::GraphicsKind,
};

#[path = "rsp_math.rs"]
mod math;
use math::{
    IDENTITY, Matrix, Point, Viewport, clip, dot, matrix, multiply, signed, texgen, transform, unit,
};

type Result<T> = core::result::Result<T, Fault>;
const MAX_COMMANDS: usize = 65_536;
const LIGHTING: u32 = 0x20000;
const TEX_GEN: u32 = 0x40000;

fn block(ram: &[u8], addr: usize, len: usize) -> Result<&[u8]> {
    ram.get(addr..)
        .and_then(|tail| tail.get(..len))
        .ok_or(Fault::RspBounds(addr as u32))
}

#[derive(Clone, Copy)]
struct List {
    pc: usize,
    end: usize,
}

impl List {
    fn fetch(&mut self, ram: &[u8]) -> Result<(u32, u32)> {
        let data = block(&ram[..self.end], self.pc, 8)?;
        self.pc += 8;
        Ok((
            u32::from_be_bytes(data[..4].try_into().unwrap()),
            u32::from_be_bytes(data[4..].try_into().unwrap()),
        ))
    }

    fn rectangle(&mut self, ram: &[u8], modern: bool) -> Result<(u32, u32)> {
        let (a, st) = self.fetch(ram)?;
        let (b, delta) = self.fetch(ram)?;
        match (modern, a >> 24, b >> 24) {
            (true, 0xe1, 0xf1) | (false, 0xb4, 0xb3) | (false, 0xb3, 0xb2) => Ok((st, delta)),
            _ => Err(Fault::RspCommand(a)),
        }
    }

    // Fast3D can inline a raw triangle one 32-bit payload at a time.
    // Each pair is HALF_1 + HALF_CONT, except the last pair ends in HALF_2.
    fn edge(&mut self, ram: &mut [u8], header: u32, dp: &mut Rdp) -> Result<()> {
        let mut buffer = [0; MAX_EDGE_WORDS];
        let n = edge_words(header);
        buffer[0] = header;
        for (i, dst) in buffer.iter_mut().enumerate().take(n).skip(1) {
            let (w, value) = self.fetch(ram)?;
            let expected = if i == n - 1 {
                0xb3
            } else if i % 2 == 1 {
                0xb2
            } else {
                0xb4
            };
            if w >> 24 != expected {
                return Err(Fault::RspCommand(w));
            }
            *dst = value;
        }
        dp.edge_triangle(ram, &buffer[..n])
    }
}

#[derive(Clone, Copy, Default)]
struct Light {
    color: [u8; 3],
    direction: [f32; 3],
}

struct Graphics {
    modern: bool,
    fast: bool,
    segments: [u32; 16],
    model: [Matrix; 32],
    top: usize,
    projection: Matrix,
    combined: Matrix,
    viewport: Viewport,
    vertices: [Point; 32],
    loaded: u32,
    lights: [Light; 8],
    directional: usize,
    look_at: [[f32; 3]; 2],
    fog: [f32; 2],
    geometry: u32,
    texture: Option<usize>,
    scales: [f32; 2],
    modes: [u32; 2],
}

impl Graphics {
    fn new(kind: GraphicsKind) -> Self {
        Self {
            modern: matches!(kind, GraphicsKind::F3dex2),
            fast: matches!(kind, GraphicsKind::Fast3D | GraphicsKind::GoldenEye),
            segments: [0; 16],
            model: [IDENTITY; 32],
            top: 0,
            projection: IDENTITY,
            combined: IDENTITY,
            viewport: Viewport {
                scale: [160., -120., 0.5],
                center: [160., 120., 0.5],
            },
            vertices: [Point::default(); 32],
            loaded: 0,
            lights: [Light::default(); 8],
            directional: 0,
            look_at: [[1., 0., 0.], [0., 1., 0.]],
            fog: [0., 0.],
            geometry: 0,
            texture: None,
            scales: [1.; 2],
            modes: [0; 2],
        }
    }

    fn address(&self, raw: u32) -> usize {
        let base = self.segments[((raw >> 24) & 15) as usize];
        ((base + (raw & 0xff_ffff)) & 0xff_ffff) as usize
    }

    fn mtx(&mut self, ram: &[u8], w: u32, addr: usize) -> Result<()> {
        let (projection, load, push) = if self.modern {
            (w & 4 != 0, w & 2 != 0, w & 1 == 0)
        } else {
            (w & 0x10000 != 0, w & 0x20000 != 0, w & 0x40000 != 0)
        };
        let data = matrix(block(ram, addr, 64)?);
        let target = if projection {
            &mut self.projection
        } else {
            if push {
                if self.top + 1 >= self.model.len() {
                    return Err(Fault::RspCommand(w));
                }
                self.model[self.top + 1] = self.model[self.top];
                self.top += 1;
            }
            &mut self.model[self.top]
        };
        *target = if load { data } else { multiply(&data, target) };
        self.combined = multiply(&self.model[self.top], &self.projection);
        Ok(())
    }

    fn pop_matrix(&mut self, w: u32, data: u32) -> Result<()> {
        let count = if self.modern { data as usize / 64 } else { 1 };
        self.top = self.top.checked_sub(count).ok_or(Fault::RspCommand(w))?;
        self.combined = multiply(&self.model[self.top], &self.projection);
        Ok(())
    }

    fn move_mem(&mut self, ram: &[u8], w: u32, addr: usize) -> Result<()> {
        let idx = if self.modern {
            w & 255
        } else {
            (w >> 16) & 255
        };
        // The first two slots are LookAt axes, followed by light records.
        let slot = match (self.modern, idx) {
            (true, 8) | (false, 0x80) => {
                self.viewport = Viewport::read(block(ram, addr, 16)?);
                return Ok(());
            }
            (true, 14) | (false, 0x9e) => {
                self.combined = matrix(block(ram, addr, 64)?);
                return Ok(());
            }
            (false, 0x98 | 0x9a | 0x9c) => return Ok(()), // ForceMatrix continuation
            (true, 10) => ((w >> 8) & 255) / 3,
            (false, 0x82) => 1,
            (false, 0x84) => 0,
            (false, 0x86..=0x94) => 2 + (idx - 0x86) / 2,
            _ => return Err(Fault::RspCommand(w)),
        } as usize;
        // Ambient records can be only eight bytes long.
        let size = if self.modern {
            (((w >> 19) & 31) + 1) * 8
        } else {
            w & 0xffff
        };
        let bytes = block(ram, addr, if size < 12 { 8 } else { 12 })?;
        let direction = if bytes.len() >= 11 {
            unit(core::array::from_fn(|i| bytes[i + 8] as i8 as f32))
        } else {
            [0.; 3]
        };
        if slot < 2 {
            self.look_at[slot] = direction;
        } else {
            let light = self.lights.get_mut(slot - 2).ok_or(Fault::RspCommand(w))?;
            *light = Light {
                color: [bytes[0], bytes[1], bytes[2]],
                direction,
            };
        }
        Ok(())
    }

    fn move_word(&mut self, w: u32, value: u32) -> Result<()> {
        let (idx, offset) = if self.modern {
            ((w >> 16) & 255, w & 0xffff)
        } else {
            (w & 255, (w >> 8) & 0xffff)
        };
        let off = offset as usize;
        match idx {
            0 if off < 64 && off & 3 == 0 => {
                for i in 0..2 {
                    let n = (off & 31) / 2 + i;
                    let elem = &mut self.combined[n / 4][n % 4];
                    let old = (*elem * 65536.) as i32 as u32;
                    let part = (value >> (16 - i * 16)) & 0xffff;
                    let fixed = if off < 32 {
                        part << 16 | (old & 0xffff)
                    } else {
                        (old & 0xffff_0000) | part
                    };
                    *elem = fixed as i32 as f32 / 65536.;
                }
            }
            2 => {
                let n = if self.modern {
                    value / 24
                } else {
                    ((value & 0x7fff_ffff) / 32).saturating_sub(1)
                };
                if n >= self.lights.len() as u32 {
                    return Err(Fault::RspCommand(w));
                }
                self.directional = n as usize;
            }
            4 | 14 => (), // clip ratio and fixed-point W normalization
            6 => self.segments[(off >> 2) & 15] = value & 0xff_ffff,
            8 => self.fog = [(value >> 16) as i16 as f32, value as i16 as f32],
            10 => {
                let n = off / if self.modern { 24 } else { 32 };
                let light = self.lights.get_mut(n).ok_or(Fault::RspCommand(w))?;
                light.color.copy_from_slice(&value.to_be_bytes()[..3]);
            }
            12 if self.modern => (), // ForceMatrix already applied by MoveMem
            12 => self.modify(w, off / 40, off % 40, value)?,
            _ => return Err(Fault::RspCommand(w)),
        }
        Ok(())
    }

    fn vertex(&self, bytes: &[u8]) -> Point {
        let pos = transform(
            [signed(bytes, 0), signed(bytes, 2), signed(bytes, 4), 1.],
            &self.combined,
        );
        let mut st = [signed(bytes, 8) / 32., signed(bytes, 10) / 32.];
        let mut rgba = [bytes[12], bytes[13], bytes[14], bytes[15]];
        if self.geometry & LIGHTING != 0 {
            let local = [
                rgba[0] as i8 as f32,
                rgba[1] as i8 as f32,
                rgba[2] as i8 as f32,
                0.,
            ];
            let [x, y, z, _] = transform(local, &self.model[self.top]);
            let normal = unit([x, y, z]);
            let mut color = self.lights[self.directional].color.map(f32::from);
            for light in &self.lights[..self.directional] {
                let brightness = dot(normal, light.direction).max(0.);
                for (channel, intensity) in color.iter_mut().zip(light.color) {
                    *channel += intensity as f32 * brightness;
                }
            }
            for (dst, c) in rgba.iter_mut().zip(color) {
                *dst = (c + 0.5) as u8;
            }
            if self.geometry & TEX_GEN != 0 {
                st = self
                    .look_at
                    .map(|dir| texgen(dot(normal, dir), self.geometry & 0x80000 != 0));
            }
        }
        if self.geometry & 0x10000 != 0 && pos[3] > 0. {
            rgba[3] = (pos[2] / pos[3] * self.fog[0] + self.fog[1]) as u8;
        }
        Point {
            pos,
            st: [st[0] * self.scales[0], st[1] * self.scales[1]],
            rgba,
        }
    }

    fn load_vertices(&mut self, ram: &[u8], w: u32, addr: usize) -> Result<()> {
        let (first, count) = if self.modern {
            let count = (w >> 12) & 255;
            let end = (w >> 1) & 127;
            (end.checked_sub(count).ok_or(Fault::RspCommand(w))?, count)
        } else if self.fast {
            ((w >> 16) & 15, 1 + ((w >> 20) & 15))
        } else {
            ((w >> 17) & 127, (w >> 10) & 63)
        };
        if count == 0 || first + count > if self.fast { 16 } else { 32 } {
            return Err(Fault::RspCommand(w));
        }
        let data = block(ram, addr, count as usize * 16)?;
        for (offset, bytes) in data.as_chunks::<16>().0.iter().enumerate() {
            let index = first as usize + offset;
            self.vertices[index] = self.vertex(bytes);
            self.loaded |= 1 << index;
        }
        Ok(())
    }

    fn point(&self, w: u32, i: usize) -> Result<Point> {
        if i >= 32 || self.loaded & (1 << i) == 0 {
            return Err(Fault::RspCommand(w));
        }
        Ok(self.vertices[i])
    }

    fn modify(&mut self, w: u32, index: usize, field: usize, value: u32) -> Result<()> {
        let mut p = self.point(w, index)?;
        let a = (value >> 16) as i16 as f32;
        let b = value as i16 as f32;
        match field {
            0x10 => p.rgba = value.to_be_bytes(),
            0x14 => p.st = [a / 32., b / 32.],
            0x18 => {
                p.screen(&self.viewport, 0, a * 0.25);
                p.screen(&self.viewport, 1, b * 0.25);
            }
            0x1c => p.screen(&self.viewport, 2, value as f32 / (65536. * 1023.)),
            _ => return Err(Fault::RspCommand(w)),
        }
        self.vertices[index] = p;
        Ok(())
    }

    fn culled(&self, w: u32, value: u32) -> Result<bool> {
        let (start, end) = if self.fast {
            ((w & 0xff_ffff) / 40, value / 40)
        } else {
            ((w & 0xffff) / 2, (value & 0xffff) / 2 + 1)
        };
        if start >= end || end > 32 {
            return Err(Fault::RspCommand(w));
        }
        let mut common = 0xff;
        for i in start..end {
            common &= self.point(w, i as usize)?.outside();
        }
        Ok(common != 0)
    }

    fn submit(&self, ram: &mut [u8], dp: &mut Rdp, tri: [Point; 3]) -> Result<()> {
        let vertices = tri.map(|v| v.project(&self.viewport));
        let [a, b, c] = vertices;
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        let front = if self.modern { 0x200 } else { 0x1000 };
        let face = if area < 0. { front } else { front << 1 };
        if area == 0. || !area.is_finite() || self.geometry & face != 0 {
            return Ok(());
        }
        dp.triangle(ram, vertices, self.texture, self.geometry & 1 != 0)
    }

    fn triangle(&self, ram: &mut [u8], dp: &mut Rdp, w: u32, [a, b, c]: [usize; 3]) -> Result<()> {
        let mut tri = [self.point(w, a)?, self.point(w, b)?, self.point(w, c)?];
        let [x, y, z] = tri.map(|v| v.outside());
        if x & y & z != 0 {
            return Ok(());
        }
        let smooth = if self.modern { 0x20_0000 } else { 0x200 };
        if self.geometry & (smooth | 4) == 4 {
            tri[1].rgba = tri[0].rgba;
            tri[2].rgba = tri[0].rgba;
        }
        if x | y | z == 0 {
            return self.submit(ram, dp, tri);
        }
        let mut polygon = [Point::default(); 10];
        let n = clip(tri, x | y | z, &mut polygon);
        for i in 2..n {
            self.submit(ram, dp, [polygon[0], polygon[i - 1], polygon[i]])?;
        }
        Ok(())
    }

    fn other_mode(&mut self, w: u32, value: u32, high: bool) -> Result<(u32, u32)> {
        let count = (w & 255) + u32::from(self.modern);
        let offset = (w >> 8) & 255;
        if count == 0 || count + offset > 32 {
            return Err(Fault::RspCommand(w));
        }
        let shift = if self.modern {
            32 - count - offset
        } else {
            offset
        };
        let mask = (u32::MAX >> (32 - count)) << shift;
        let target = &mut self.modes[usize::from(high)];
        *target = (*target & !mask) | (value & mask);
        Ok((0xef00_0000 | (self.modes[1] & 0xff_ffff), self.modes[0]))
    }
}

pub(crate) fn run(
    ram: &mut [u8],
    list: usize,
    bytes: usize,
    kind: GraphicsKind,
    dp: &mut Rdp,
) -> Result<()> {
    block(ram, list, bytes)?;
    let mut dl = List {
        pc: list,
        end: list + bytes,
    };
    let mut stack = [dl; 18];
    let mut depth = 0;
    let mut g = Graphics::new(kind);
    let mut half = 0;
    for _ in 0..MAX_COMMANDS {
        let (w, data) = dl.fetch(ram)?;
        let op = w >> 24;
        let addr = g.address(data);
        let mut finish = false;
        let indices = |word: u32| {
            let stride = if g.fast { 10 } else { 2 };
            [16, 8, 0].map(|shift| ((word >> shift) as u8 / stride) as usize)
        };
        match (g.modern, op) {
            (_, 0 | 0xc0) | (true, 0xe0) => (),
            (false, 0x06) | (true, 0xde) => {
                if w & 0x10000 == 0 {
                    *stack.get_mut(depth).ok_or(Fault::RspCommand(w))? = dl;
                    depth += 1;
                }
                dl = List {
                    pc: addr,
                    end: ram.len(),
                };
            }
            (false, 0xb8) | (true, 0xdf) => finish = true,
            (false, 0x01) | (true, 0xda) => g.mtx(ram, w, addr)?,
            (false, 0xbd) | (true, 0xd8) => g.pop_matrix(w, data)?,
            (false, 0x03) | (true, 0xdc) => g.move_mem(ram, w, addr)?,
            (false, 0xbc) | (true, 0xdb) => g.move_word(w, data)?,
            (false, 0x04) | (true, 0x01) => g.load_vertices(ram, w, addr)?,
            (false, 0xb2) | (true, 0x02) if !g.fast => {
                g.modify(
                    w,
                    ((w & 0xffff) >> 1) as usize,
                    ((w >> 16) & 255) as usize,
                    data,
                )?;
            }
            (false, 0xbe) | (true, 0x03) => finish = g.culled(w, data)?,
            (false, 0xb0) | (true, 0x04) if !g.fast => {
                let v = g.point(w, ((w >> 1) & 0x7ff) as usize)?;
                if v.project(&g.viewport).z * (1023. * 65536.) <= data as i32 as f32 {
                    dl = List {
                        pc: g.address(half),
                        end: ram.len(),
                    };
                }
            }
            (false, 0xb6) => g.geometry &= !data,
            (false, 0xb7) => g.geometry |= data,
            (true, 0xd9) => g.geometry = (g.geometry & (w & 0xff_ffff)) | data,
            (false, 0xbb) | (true, 0xd7) => {
                let on = w & if g.modern { 0xfe } else { 0xff };
                g.texture = (on != 0).then_some(((w >> 8) & 7) as usize);
                g.scales = [(data >> 16) as f32 / 65536., data as u16 as f32 / 65536.];
            }
            (false, 0xbf) => g.triangle(ram, dp, w, indices(data))?,
            (true, 0x05) => g.triangle(ram, dp, w, indices(w))?,
            (false, 0xb1) if kind == GraphicsKind::GoldenEye => {
                // TriX interleaves the first two indices in the lower word.
                for i in 0..4 {
                    let pair = data >> (i * 8);
                    if pair == 0 {
                        break;
                    }
                    let tri = [pair & 15, pair >> 4 & 15, w >> (i * 4) & 15];
                    g.triangle(ram, dp, w, tri.map(|n| n as usize))?;
                }
            }
            (false, 0xb1) | (true, 0x06 | 0x07) if !g.fast => {
                g.triangle(ram, dp, w, indices(w))?;
                g.triangle(ram, dp, w, indices(data))?;
            }
            (false, 0xb5) => {
                let [a, b, c, d] = data
                    .to_be_bytes()
                    .map(|i| (i / if g.fast { 10 } else { 2 }) as usize);
                g.triangle(ram, dp, w, [a, b, c])?;
                g.triangle(ram, dp, w, [a, c, d])?;
            }
            (false, 0xb4) if g.fast && matches!(data >> 24, 0xc8..=0xcf) => {
                dl.edge(ram, data, dp)?;
            }
            (false, 0xb4) | (true, 0xe1) => half = data,
            (false, 0xb9 | 0xba) | (true, 0xe2 | 0xe3) => {
                let (hi, lo) = g.other_mode(w, data, matches!(op, 0xba | 0xe3))?;
                dp.command(ram, hi, lo, None)?;
            }
            (_, 0xe4 | 0xe5) => dp.command(ram, w, data, Some(dl.rectangle(ram, g.modern)?))?,
            (_, 0xfd..=0xff) => dp.command(ram, w, addr as u32, None)?,
            (_, 0xe6..=0xfc) => {
                if op == 0xef {
                    g.modes = [data, w & 0xff_ffff];
                }
                dp.command(ram, w, data, None)?;
            }
            (false, 0xaf) | (true, 0xdd) => return Err(Fault::RspMicrocode(addr as u32)),
            _ => return Err(Fault::RspCommand(w)),
        }
        if finish {
            if depth == 0 {
                return Ok(());
            }
            depth -= 1;
            dl = stack[depth];
        }
    }
    Err(Fault::RspBounds(dl.pc as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use GraphicsKind::*;

    fn commands(ram: &mut [u8], offset: usize, commands: &[(u32, u32)]) -> usize {
        for (i, &(w, data)) in commands.iter().enumerate() {
            let at = offset + 8 * i;
            ram[at..at + 4].copy_from_slice(&w.to_be_bytes());
            ram[at + 4..at + 8].copy_from_slice(&data.to_be_bytes());
        }
        commands.len() * 8
    }

    fn square(ram: &mut [u8]) {
        // A 64x64 viewport followed by four red vertices.
        for (i, n) in [128i16, 128, 511, 0, 128, 128, 511, 0]
            .into_iter()
            .enumerate()
        {
            let at = 0x440 + i * 2;
            ram[at..at + 2].copy_from_slice(&n.to_be_bytes());
        }
        for i in 0..4 {
            let v = &mut ram[0x450 + i * 16..][..16];
            let x = if i & 1 == 0 { -1i16 } else { 1 };
            let y = if i & 2 == 0 { -1i16 } else { 1 };
            v[0..2].copy_from_slice(&x.to_be_bytes());
            v[2..4].copy_from_slice(&y.to_be_bytes());
            v[12..16].copy_from_slice(&[255, 0, 0, 255]);
        }
    }

    #[test]
    fn segmented_nested_lists_render_the_same_square_in_all_four_dialects() {
        for kind in [Fast3D, GoldenEye, F3dex, F3dex2] {
            let mut ram = [0; 0x3000];
            let mut dp = Rdp::default();
            square(&mut ram);
            let modern = kind == F3dex2;
            let end = if modern { 0xdf00_0000 } else { 0xb800_0000 };
            let bytes = commands(
                &mut ram,
                0,
                &[
                    (if modern { 0xdb06_0008 } else { 0xbc00_0806 }, 0x400), // segment 2
                    (0xff10_003f, 0x0200_0c00), // RGBA16 image in segment 2
                    (if modern { 0xdc08_0008 } else { 0x0380_0010 }, 0x0200_0040),
                    (if modern { 0xde00_0000 } else { 0x0600_0000 }, 0x0200_0000),
                    (0xe900_0000, 0),
                    (end, 0),
                ],
            );
            let (load, first, second) = match kind {
                Fast3D => (
                    0x0430_0040,
                    (0xbf00_0000, 0x0000_0a14),
                    (0xbf00_0000, 0x000a_1e14),
                ),
                GoldenEye => (0x0430_0040, (0xb100_0022, 0x0000_3110), (0, 0)),
                F3dex => (0x0400_103f, (0xb100_0204, 0x0002_0604), (0, 0)),
                F3dex2 => (0x0100_4008, (0x0700_0204, 0x0002_0604), (0, 0)),
            };
            commands(
                &mut ram,
                0x400,
                &[(load, 0x0200_0050), first, second, (end, 0)],
            );
            run(&mut ram, 0, bytes, kind, &mut dp).unwrap();
            assert!(dp.full_sync);
            assert_eq!(dp.triangles, 2, "{kind:?}");
            assert!(
                ram[0x1000..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|p| *p == [0xf8, 1]),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn model_push_projection_and_pop_recompute_the_combined_matrix() {
        let mut ram = [0; 128];
        for offset in [0, 64] {
            for i in 0..4 {
                ram[offset + i * 10 + 1] = 1;
            }
        }
        ram[1] = 0;
        ram[32] = 128; // model scales X by 1/2
        ram[64 + 24..64 + 26].fill(255);
        ram[64 + 32 + 24] = 192; // projection translates X by -1/4
        let mut g = Graphics::new(F3dex2);
        g.mtx(&ram, 0xda38_0007, 64).unwrap();
        g.mtx(&ram, 0xda38_0000, 0).unwrap();
        assert_eq!(g.top, 1);
        let mut v = [0; 16];
        v[1] = 1;
        assert_eq!(g.vertex(&v).pos, [0.25, 0., 0., 1.]);
        g.pop_matrix(0xd838_0002, 64).unwrap();
        assert_eq!(g.vertex(&v).pos, [0.75, 0., 0., 1.]);
    }

    #[test]
    fn backface_culling_and_flat_color_apply_after_vertex_modification() {
        let mut ram = [0; 0x3000];
        square(&mut ram);
        let mut dp = Rdp::default();
        let bytes = commands(
            &mut ram,
            0,
            &[
                (0xff10_003f, 0x1000),
                (0xdc08_0008, 0x440),
                (0xd9ff_ffff, 0x404), // backface culling, flat shading
                (0x0100_4008, 0x450),
                (0x0210_0000, 0x00ff_00ff), // first vertex is now green
                (0x0600_0204, 0x0002_0406), // front and back
                (0xdf00_0000, 0),
            ],
        );
        run(&mut ram, 0, bytes, F3dex2, &mut dp).unwrap();
        assert_eq!(dp.triangles, 1);
        let green = 0x1000 + 2 * (48 * 64 + 16);
        let blank = 0x1000 + 2 * (16 * 64 + 48);
        assert_eq!(&ram[green..green + 2], &[7, 0xc1]);
        assert_eq!(&ram[blank..blank + 2], &[0, 0]);
    }

    #[test]
    fn directional_lighting_adds_to_ambient_and_preserves_vertex_alpha() {
        let mut data = [0; 24];
        data[..3].copy_from_slice(&[120, 45, 255]);
        data[10] = 127;
        data[16..19].copy_from_slice(&[10, 20, 30]);
        for (kind, num, light, ambient, count) in [
            (Fast3D, 0xbc00_0002, 0x0386_0010, 0x0388_0008, 0x8000_0040),
            (F3dex2, 0xdb02_0000, 0xdc08_060a, 0xdc00_090a, 24),
        ] {
            let mut g = Graphics::new(kind);
            g.move_word(num, count).unwrap();
            g.move_mem(&data, light, 0).unwrap();
            g.move_mem(&data, ambient, 16).unwrap();
            g.geometry = LIGHTING;
            g.scales = [0.5, 0.25];
            let mut v = [0; 16];
            v[8..12].copy_from_slice(&[0, 64, 255, 128]);
            v[14..].copy_from_slice(&[127, 75]);
            assert_eq!(g.vertex(&v).rgba, [130, 65, 255, 75]);
            assert_eq!(g.vertex(&v).st, [1., -1.]);
            v[14] = 129;
            assert_eq!(g.vertex(&v).rgba, [10, 20, 30, 75]);
            g.geometry |= TEX_GEN;
            assert_eq!(g.vertex(&v).st, [256., 128.]);
        }
    }

    #[test]
    fn near_plane_clipping_interpolates_before_perspective_division() {
        let p = |pos, s| Point {
            pos,
            st: [s, 0.],
            rgba: [0; 4],
        };
        let tri = [
            p([0., 1., -2., 1.], 0.),
            p([-1., -1., 0., 1.], 10.),
            p([1., -1., 0., 1.], 20.),
        ];
        let mut polygon = [Point::default(); 10];
        assert_eq!(clip(tri, tri[0].outside(), &mut polygon), 4);
        assert_eq!(polygon[0].pos, [0.5, 0., -1., 1.]);
        assert_eq!(polygon[1].st, [5., 0.]);
    }

    #[test]
    fn texture_rectangle_consumes_both_halves_and_resolves_the_source_segment() {
        let mut ram = [0; 512];
        let source = [0xf8, 1, 7, 193];
        ram[256..260].copy_from_slice(&source);
        let bytes = commands(
            &mut ram,
            0,
            &[
                (0xdb06_0004, 256),
                (0xff10_0001, 384),
                (0xfd10_0001, 0x0100_0000),
                (0xf510_0200, 0),
                (0xf400_0000, 1 << 14),
                (0xe300_0a01, 0x0020_0000), // set copy cycle via partial othermode
                (0xe400_4000, 0),
                (0xe100_0000, 0),
                (0xf100_0000, 0x1000_0400),
                (0xdf00_0000, 0),
            ],
        );
        run(&mut ram, 0, bytes, F3dex2, &mut Rdp::default()).unwrap();
        assert_eq!(&ram[384..388], &source);
    }

    #[test]
    fn malformed_stack_loops_truncated_commands_and_invalid_indices_stop() {
        let mut ram = [0; 64];
        let mut dp = Rdp::default();
        for (w, data, error) in [
            (0xde00_0000, 0, Fault::RspCommand(0xde00_0000)), // recursive call
            (0xda38_0002, 0x18, Fault::RspBounds(0x18)),      // short matrix
            (0xd838_0002, 64, Fault::RspCommand(0xd838_0002)), // matrix underflow
            (0xde01_0000, 0, Fault::RspBounds(0)),            // infinite jump
            (0xe400_0000, 0, Fault::RspBounds(8)),            // missing rectangle halves
            (0x0100_5004, 0, Fault::RspCommand(0x0100_5004)), // end < count
            (0x0100_1002, 60, Fault::RspBounds(60)),          // short vertex data
            (0x0500_02fe, 0, Fault::RspCommand(0x0500_02fe)), // no vertices
            (0xe300_00ff, 0, Fault::RspCommand(0xe300_00ff)), // invalid mode shift
        ] {
            commands(&mut ram, 0, &[(w, data)]);
            assert_eq!(run(&mut ram, 0, 8, F3dex2, &mut dp), Err(error));
        }
        assert_eq!(
            run(&mut ram, 0, usize::MAX, F3dex2, &mut dp),
            Err(Fault::RspBounds(0))
        );
    }
}
