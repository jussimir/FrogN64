// SPDX-License-Identifier: GPL-2.0-or-later
//! Shared acceptance criteria on the Mac and PSP. No host floating-point results.
use frogn64_core::{Frame, Machine, Source};

pub const BATCH: u32 = 16_384;
pub const FRAMES: u32 = 32;
pub const CENTER: u32 = 0x7d0b_fd14;
pub const RIGHT: u32 = 0x5ad9_4ec8;

pub fn probe<S: Source>(guest: &Machine<'_, S>) -> Result<(), &'static str> {
    let r = guest.cpu().registers();
    if r[23] != 0xf064 || !matches!(guest.cpu().pc(), 0x8000_0550 | 0x8000_0554) {
        return Err("IPL3 / PI / branch");
    }
    if r[16] != 0x4040_0000 || r[17] != 0x4022_0000_0000_0000 {
        return Err("COP1 single or double");
    }
    if r[18] != 0x4040_0000_4022_0000 {
        return Err("SP DMA round trip");
    }
    if r[19] != guest.ram().len() as u64 || r[21] != 0xf064 {
        return Err("Last RDRAM word");
    }
    if r[22] != r[18] {
        return Err("TLB translated read");
    }
    let stats = guest.rsp_stats();
    if stats.audio_tasks != 1
        || stats.audio_commands != 5
        || !guest.ram()[0xe00..0xe20]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pair| pair == &[2, 0, 0xfe, 0])
    {
        return Err("RSP audio mix");
    }
    if stats.graphics_tasks != 1
        || stats.dp_syncs != 1
        || !guest.ram()[0xf00..0xf18]
            .as_chunks::<2>()
            .0
            .iter()
            .all(|px| px == &[0xf8, 1])
        || guest.ram()[0xf18] != 0
    {
        return Err("RSP display list");
    }
    if r[24..28] != [0x243, 1, 0x243, 0x21] || r[14..16] != [0x20, 0] {
        return Err("SP / DP interrupt");
    }
    Ok(())
}

pub fn fingerprint(frame: Frame<'_>) -> Result<u32, &'static str> {
    if (frame.width(), frame.height()) != (320, 240) {
        return Err("VI dimensions");
    }
    let mut hash = 0x811c_9dc5u32;
    for y in 0..240 {
        for x in 0..320 {
            hash = (hash ^ frame.pixel(x, y).ok_or("VI bounds")?).wrapping_mul(0x0100_0193);
        }
    }
    Ok(hash)
}

// Six polls right, six left, then idle. The test freezes input so a user
// touching the keypad cannot invalidate the reference image.
pub fn buttons(step: u32) -> u16 {
    match step {
        1..=6 => 0x100,
        7..=12 => 0x200,
        _ => 0,
    }
}

pub fn reference(step: u32) -> Option<u32> {
    match step {
        0 | 12 | 31 => Some(CENTER),
        6 => Some(RIGHT),
        _ => None,
    }
}
