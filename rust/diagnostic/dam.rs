//! Deterministic controller input for the GoldenEye USA boot probe.
//! Sample at the same CPU slice boundaries on the host and the PSP.
pub const SLICE: u32 = 100_000;

pub fn buttons(field: u64) -> u16 {
    // Pulse START for eight fields at a time. Release the pad after the
    // opening sequence so the next input does not keep toggling the watch.
    if (70..=1250).contains(&field) && (field - 70) % 55 < 8 {
        0x1000
    } else {
        0
    }
}
