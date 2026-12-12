//! Build a self-contained, direct-boot test cartridge for FrogN64.
//! The host draws the static scene once. The MIPS program controls all DMA,
//! movement, sprite compositing and page flips, with no emulator extensions.

use std::{env, fs, io};

const ENTRY: u32 = 0x8000_0400;
const IMAGE: u32 = 0x4000; // ROM offset of the 320x240 RGBA5551 background
const WIDTH: i32 = 320;
const HEIGHT: i32 = 240;

fn rgba(rgb: u32) -> u16 {
    (((rgb >> 8) & 0xf800) | ((rgb >> 5) & 0x7c0) | ((rgb >> 2) & 0x3e) | 1) as u16
}

struct Canvas(Vec<u16>);

impl Canvas {
    fn line(&mut self, x: i32, y: i32, n: i32, color: u32) {
        if (0..HEIGHT).contains(&y) && n > 0 {
            let p = y * WIDTH;
            self.0[(p + x.clamp(0, WIDTH)) as usize..(p + (x + n).clamp(0, WIDTH)) as usize]
                .fill(rgba(color));
        }
    }
    fn oval(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        for dy in -h..=h {
            let dx = ((h * h - dy * dy) * w * w).isqrt() / h;
            self.line(x - dx, y + dy, 2 * dx + 1, color);
        }
    }
}

// Fixed seed and integer arithmetic make the test image reproducible.
fn pond() -> Vec<u16> {
    let mut c = Canvas(vec![0; (WIDTH * HEIGHT) as usize]);
    let mut seed = 815u32;
    let mut rand = |limit: i32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as i32 % limit
    };
    let gradient = [
        (0, 0x141d46u32),
        (40, 0x483376),
        (80, 0xc96585),
        (119, 0xffb778),
        (120, 0xa66391),
        (153, 0x5e5289),
        (203, 0x243e6b),
        (240, 0x122442),
    ];
    for pair in gradient.windows(2) {
        let [(y0, a), (y1, b)] = [pair[0], pair[1]];
        for y in y0..y1 {
            let t = ((y - y0) * 256 / (y1 - y0)) as u32;
            let mut rgb = 0;
            for i in [0, 8, 16] {
                rgb |= ((((a >> i) & 255) * (256 - t) + ((b >> i) & 255) * t) >> 8) << i;
            }
            c.line(0, y, WIDTH, rgb);
        }
    }
    for _ in 0..125 {
        c.line(
            rand(WIDTH),
            rand(79),
            1,
            [0x9783c7, 0xffdfbf, 0xb8b9f0][rand(3) as usize],
        );
    }
    for (x, y) in [
        (26, 28),
        (105, 63),
        (181, 22),
        (287, 42),
        (223, 13),
        (75, 15),
        (164, 44),
    ] {
        c.line(x - 2, y, 5, 0xffcbaa);
        for i in -2..=2 {
            c.line(x, y + i, 1, 0xfff6c8);
        }
    }
    // Moon and streaks of cloud.
    for (r, color) in [
        (31, 0x704280),
        (26, 0xac5587),
        (22, 0xffb478),
        (21, 0xffe699),
        (19, 0xfff6cf),
    ] {
        c.oval(234, 56, r, r, color);
    }
    for (x, y, color) in [
        (34, 58, 0xb36391),
        (104, 70, 0xe2788a),
        (267, 65, 0xdc7286),
        (207, 84, 0xff9988),
    ] {
        for _ in 0..10 {
            let d = rand(45) - 22;
            c.line(x + d, y + rand(5), 8 + rand(18), color);
        }
    }
    // Layered silhouettes, with conifers at the waterline.
    for (base, color) in [(89, 0x73437b), (103, 0x453062), (117, 0x24254f)] {
        let mut h = base;
        for x in 0..WIDTH {
            if x % 2 == 0 {
                h = (h + rand(5) - 2).clamp(base - 9, base + 7);
            }
            let top = h - (x - 160i32).abs() / 10;
            for y in top.min(119)..=119 {
                c.line(x, y, 1, color);
            }
            if base == 117 && rand(5) == 0 {
                let size = 3 + rand(10) + (x - 160i32).abs() / 14;
                for dy in 0..size {
                    let w = dy / 5;
                    c.line(x - w, top - size + dy, 2 * w + 1, color);
                }
            }
        }
    }
    for _ in 0..425 {
        let y = 121 + rand(119);
        let col = if y < 165 { 0xc77a98 } else { 0x4171a0 };
        c.line(rand(WIDTH), y, rand(11) + 1, col);
    }
    for j in 0..66 {
        let w = 3 + rand(20) - j / 6;
        c.line(
            234 + rand(35) - 17 - w / 2,
            121 + rand(42) + j,
            w,
            if j < 28 { 0xffca89 } else { 0xe7868c },
        );
    }
    // Lilies, flowers, and reeds in the foreground.
    for (x, y, r, bloom) in [
        (82, 142, 17, false),
        (54, 176, 24, true),
        (267, 188, 21, false),
        (100, 218, 25, false),
        (230, 216, 33, true),
        (187, 226, 14, false),
        (282, 135, 12, true),
    ] {
        c.oval(x, y + 2, r, r / 4, 0x161f41);
        c.oval(x, y, r, r / 4, 0x43bc91);
        c.oval(x, y + 1, r - 1, r / 4, 0x1c716d);
        c.line(x + 2, y, r, 0x113f57);
        if bloom {
            for d in [-5, 5, 0] {
                c.oval(x + d, y - 6, 3, if d == 0 { 6 } else { 4 }, 0xff9eb0);
                c.oval(x + d, y - 4, 3, 2, 0xffdfcb);
            }
            c.oval(x, y - 3, 4, 2, 0xffbc48);
        }
    }
    for side in [0, 1] {
        for _ in 0..70 {
            let d = rand(62);
            let x = if side == 0 { d } else { 319 - d };
            let h = rand(73 - d) + 4;
            let lean = rand(26) - 13;
            let col = if h > 38 { 0x182347 } else { 0x0e1a36 };
            for i in 0..h {
                c.line(x + lean * i * i / (h * h), 239 - i, 1 + (h - i) / 9, col);
            }
            if h > 49 {
                c.oval(x + lean, 237 - h, 2, 7, col);
            }
        }
    }
    for (x, y) in [
        (21, 158),
        (33, 171),
        (74, 198),
        (302, 147),
        (264, 215),
        (242, 184),
        (89, 128),
        (297, 179),
    ] {
        c.oval(x, y, 2, 2, 0xb98868);
        c.line(x, y, 2, 0xffff8b);
    }
    c.0
}

const FROG: [&str; 18] = [
    "     ####      ####     ",
    "    #lllg#    #lllg#    ",
    "   #llwwwg####llwwwg#   ",
    "   #lw#wwglllllw#wwg#   ",
    "   #lw##wggggggw##wg#   ",
    "   #ggwwggggggggwwgg#   ",
    "  #lggggggggggggggggg#  ",
    "  #ggppgg#gggg#ggppgg#  ",
    "  #ggppggg####gggppgg#  ",
    "   #sggggggggggggggs#   ",
    "    ##sggwwwwwwggs##    ",
    "   #lgsgwwwwwwwwgsgl#   ",
    "  #lgsggwwwwwwwwggsgl#  ",
    "  #ggsggwwwwwwwwggsgg#  ",
    "   #ssgggwwwwwwgggss#   ",
    " ##ggg#ggg####ggg#ggg## ",
    "  #### ###    ### ####  ",
    "~~~~~  ~~~~~~~~~~  ~~~~~",
];

// VR4300 instruction encoders. Immediate arguments are raw 16-bit fields.
fn i(op: u32, rt: u32, rs: u32, arg: i32) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (arg as u16 as u32)
}
fn add(rd: u32, rs: u32, rt: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | 0x21
}
fn li(rt: u32, v: u32) -> [u32; 2] {
    [i(15, rt, 0, (v >> 16) as i32), i(13, rt, rt, v as i32)]
}
fn sw(rt: u32, base: u32, off: i32) -> u32 {
    i(43, rt, base, off)
}

fn program() -> Vec<u32> {
    let mut p = Vec::new();
    // $5 VI, $6 PI, $7 SI, $8 hidden buffer, $9 flip mask, $10 command.
    p.extend(li(5, 0xa440_0000));
    p.extend(li(6, 0xa460_0000));
    p.extend(li(7, 0xa480_0000));
    p.extend(li(8, 0x0020_0000));
    p.extend(li(9, 0x0004_0000));
    p.extend(li(10, 0x0010_0000));
    p.extend(li(11, 0x1fc0_07c0));
    p.extend(li(12, 0xa010_0000));
    p.extend(li(13, 0xa000_0000));
    p.extend(li(14, ENTRY + IMAGE - 0x1000)); // immutable background from direct boot
    for fb in [0x0020_0000, 0x0024_0000] {
        p.extend(li(1, fb));
        p.extend(li(2, 0x1000_0000 + IMAGE));
        p.extend(li(3, (WIDTH * HEIGHT * 2 - 1) as u32));
        p.extend([sw(1, 6, 0), sw(2, 6, 4), sw(3, 6, 12)]);
    }
    for (off, val) in [(8, 320), (40, 0x0025_0205), (52, 1024), (0, 2)] {
        p.extend(li(1, val));
        p.push(sw(1, 5, off));
    }
    // Pad 1, command 01. The SI request stays in PIF RAM for repeated reads.
    p.extend(li(1, 0xff01_0401));
    p.extend(li(2, 0xfe00_0000));
    p.extend([
        sw(1, 12, 0),
        sw(2, 12, 8),
        i(9, 1, 0, 1),
        sw(1, 12, 60),
        sw(10, 7, 0),
        sw(11, 7, 16),
    ]);
    p.extend([
        i(9, 15, 0, 136),
        i(9, 16, 0, 152),
        add(17, 0, 0),
        add(18, 0, 0),
    ]);
    // Two horizontal RGBA5551 pixels per register, scaled 2x vertically.
    for (j, rgb) in [
        0x122636, 0xc5fa74, 0x63d74f, 0xfff4ce, 0x24935e, 0xff9178, 0x8bbedd,
    ]
    .into_iter()
    .enumerate()
    {
        p.extend(li(24 + j as u32, (rgba(rgb) as u32) * 0x10001));
    }
    let frame = p.len();
    p.push(0x4017_4800); // MFC0 $23, Count
    p.extend([sw(10, 7, 0), sw(11, 7, 4), sw(0, 7, 24), i(37, 3, 12, 4)]);
    // $15/$16 = x/y, clamped in 4-pixel steps.
    for (mask, reg, edge, step) in [
        (0x100, 15, 272, 4),
        (0x200, 15, 0, -4),
        (0x400, 16, 204, 4),
        (0x800, 16, 104, -4),
    ] {
        p.extend([
            i(12, 1, 3, mask),
            i(4, 1, 0, 4),
            i(9, 2, 0, edge), // ANDI, BEQ, delay slot
            i(4, reg, 2, 2),
            0,
            i(9, reg, reg, step),
        ]);
    }
    // $17/$18 are the sprite offsets in the hidden/visible buffers. First
    // restore the background under the old sprite, then draw the new one.
    p.extend([add(19, 13, 8), add(20, 19, 17), add(21, 14, 17)]);
    let mut draw = Vec::new();
    for (row, s) in FROG.iter().enumerate() {
        assert_eq!(s.len(), 24);
        for (x, ch) in s.bytes().enumerate() {
            let Some(k) = b"#lgwsp~".iter().position(|&c| c == ch) else {
                continue;
            };
            for y in [row * 2, row * 2 + 1] {
                let off = 4 * x as i32 + 2 * WIDTH * y as i32;
                p.extend([i(35, 1, 21, off), sw(1, 20, off)]);
                draw.push(sw(24 + k as u32, 20, off));
            }
        }
    }
    p.push(add(17, 18, 0));
    p.extend([i(9, 2, 0, WIDTH), 0x0202_0019, 0x0000_9012]); // MULTU $16,$2; MFLO $18
    p.extend([add(18, 18, 15), add(18, 18, 18), add(20, 19, 18)]);
    p.extend(draw);
    p.extend([sw(8, 5, 4), 0x0109_4026]); // VI_ORIGIN; XOR $8,$8,$9
    // MFC0, SUBU, SLTIU, BNE. Wait for 8192 ticks since frame start,
    // independently of how the host slices its run budget.
    p.extend([
        0x4001_4800,
        0x0037_0823,
        i(11, 1, 1, 8192),
        i(5, 1, 0, -4),
        0,
    ]);
    p.extend([i(4, 0, 0, frame as i32 - p.len() as i32 - 1), 0]);
    p
}

pub fn cartridge() -> Vec<u8> {
    let mut rom = vec![0; 0x1000];
    rom[..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    rom[32..52].copy_from_slice(b"Frog Pond           ");
    rom[0x3e] = b'E';
    for ins in program() {
        rom.extend(ins.to_be_bytes());
    }
    assert!(rom.len() <= IMAGE as usize);
    rom.resize(IMAGE as usize, 0);
    for px in pond() {
        rom.extend(px.to_be_bytes());
    }
    rom
}

fn main() -> io::Result<()> {
    let path = env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("Usage: cargo run --example pond -- <file.z64>"))?;
    fs::write(path, cartridge())
}
