//! Fast3D row vectors, split 16.16 matrices, and homogeneous clipping.
use crate::rdp::Vertex;

pub(super) type Matrix = [[f32; 4]; 4];
pub(super) const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

pub(super) fn signed(bytes: &[u8], i: usize) -> f32 {
    i16::from_be_bytes([bytes[i], bytes[i + 1]]) as f32
}

pub(super) fn matrix(bytes: &[u8]) -> Matrix {
    let mut result = IDENTITY;
    for (i, n) in result.iter_mut().flatten().enumerate() {
        let j = i * 2;
        *n = signed(bytes, j) + u16::from_be_bytes([bytes[j + 32], bytes[j + 33]]) as f32 / 65536.;
    }
    result
}

pub(super) fn transform(v: [f32; 4], m: &Matrix) -> [f32; 4] {
    core::array::from_fn(|i| v[0] * m[0][i] + v[1] * m[1][i] + v[2] * m[2][i] + v[3] * m[3][i])
}

pub(super) fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    a.map(|row| transform(row, b))
}

pub(super) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

// An exponent estimate and three Newton steps avoid a libm dependency.
fn inverse_sqrt(x: f32) -> f32 {
    if x <= 0. || !x.is_finite() {
        return 0.;
    }
    let mut r = f32::from_bits(0x5f37_59df - (x.to_bits() >> 1));
    for _ in 0..3 {
        r *= 1.5 - 0.5 * x * r * r;
    }
    r
}

pub(super) fn unit(v: [f32; 3]) -> [f32; 3] {
    let r = inverse_sqrt(dot(v, v));
    v.map(|x| x * r)
}

pub(super) fn texgen(cos: f32, linear: bool) -> f32 {
    let c = cos.clamp(-1., 1.);
    if !linear {
        return (c + 1.) * 512.;
    }
    // acos(c) = 2 asin(sqrt((1-c)/2)). Fold to the first quadrant
    // so that the expansion converges even near +/-1.
    let t = (1. - c.abs()) * 0.5;
    let a = t * inverse_sqrt(t);
    let angle = a
        * (1.
            + t * (1. / 6.
                + t * (3. / 40. + t * (5. / 112. + t * (35. / 1152. + t * 63. / 2816.)))));
    let texel = angle * (2048. / core::f32::consts::PI);
    if c < 0. { 1024. - texel } else { texel }
}

#[derive(Clone, Copy)]
pub(super) struct Viewport {
    pub scale: [f32; 3],
    pub center: [f32; 3],
}

impl Viewport {
    pub fn read(bytes: &[u8]) -> Self {
        let row = |i| {
            [
                signed(bytes, i) * 0.25,
                signed(bytes, i + 2) * 0.25,
                signed(bytes, i + 4) / 1023.,
            ]
        };
        let mut scale = row(0);
        scale[1] = -scale[1];
        Self {
            scale,
            center: row(8),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Point {
    pub pos: [f32; 4],
    pub st: [f32; 2],
    pub rgba: [u8; 4],
}

impl Point {
    pub fn project(self, view: &Viewport) -> Vertex {
        let inv_w = 1. / self.pos[3];
        let axis = |i: usize| self.pos[i] * inv_w * view.scale[i] + view.center[i];
        Vertex {
            x: axis(0),
            y: axis(1),
            z: axis(2).clamp(0., 1.),
            inv_w,
            s: self.st[0],
            t: self.st[1],
            color: self.rgba,
        }
    }

    pub fn screen(&mut self, view: &Viewport, axis: usize, value: f32) {
        if view.scale[axis] != 0. {
            self.pos[axis] = (value - view.center[axis]) * self.pos[3] / view.scale[axis];
        }
    }

    fn distance(&self, plane: usize) -> f32 {
        let w = self.pos[3];
        match plane {
            0 => w - 0.00001,
            1..=3 => w + self.pos[plane - 1],
            _ => w - self.pos[plane - 4],
        }
    }

    pub fn outside(&self) -> u8 {
        let mut bits = 0;
        for i in 0..7 {
            if self.distance(i) < 0. {
                bits |= 1 << i;
            }
        }
        bits
    }

    fn between(self, b: Self, fraction: f32) -> Self {
        let lerp = |x: f32, y: f32| x + (y - x) * fraction;
        Self {
            pos: core::array::from_fn(|i| lerp(self.pos[i], b.pos[i])),
            st: core::array::from_fn(|i| lerp(self.st[i], b.st[i])),
            rgba: core::array::from_fn(|i| {
                (lerp(self.rgba[i] as f32, b.rgba[i] as f32) + 0.5) as u8
            }),
        }
    }
}

// Clipping a convex triangle against seven planes adds at most seven corners.
// Do this before division by W so the fan shares continuous texture coordinates.
pub(super) fn clip(tri: [Point; 3], planes: u8, polygon: &mut [Point; 10]) -> usize {
    polygon[..3].copy_from_slice(&tri);
    let mut n = 3;
    let mut scratch = [Point::default(); 10];
    for i in 0..7 {
        if planes & (1 << i) == 0 {
            continue;
        }
        let mut prev = polygon[n - 1];
        let mut d0 = prev.distance(i);
        let mut count = 0;
        for &point in &polygon[..n] {
            let d1 = point.distance(i);
            if (d0 < 0.) != (d1 < 0.) {
                let Some(dst) = scratch.get_mut(count) else {
                    return 0;
                };
                *dst = prev.between(point, d0 / (d0 - d1));
                count += 1;
            }
            if d1 >= 0. {
                let Some(dst) = scratch.get_mut(count) else {
                    return 0;
                };
                *dst = point;
                count += 1;
            }
            prev = point;
            d0 = d1;
        }
        if count < 3 {
            return 0;
        }
        n = count;
        polygon[..n].copy_from_slice(&scratch[..n]);
    }
    n
}
