//! Observe the AI through guest MMIO and MI_INTR, with one tick per instruction.
use frogn64_core::{Machine, RAM_SIZE};

const SETUP: [u32; 10] = [
    0x3c08_a450, // t0 = AI
    0x3c09_a430, // t1 = MI
    0x240a_ffff, // t2 = all ones
    0x340b_0001, // t3 = enable
    0x340c_0008, // t4 = 8 bytes
    0x340d_0010, // t5 = 16 bytes
    0x340e_0020, // t6 = 32 bytes
    0x340f_05dc, // t7 = 1500
    0xad0f_0010, // DACRATE
    0xad0b_0014, // BITRATE
];
const START: u32 = 0xad0b_0008;
const PAUSE: u32 = 0xad00_0008;
const ACK: u32 = 0xad00_000c;
const PUSH_8: u32 = 0xad0c_0004;
const PUSH_16: u32 = 0xad0d_0004;
const PUSH_32: u32 = 0xad0e_0004;

fn run(country: u8, code: &[u32]) -> [u64; 32] {
    let mut rom = vec![0; 0x1000 + (SETUP.len() + code.len()) * 4];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[8..12].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x3e] = country;
    let (words, _) = rom[0x1000..].as_chunks_mut::<4>();
    for (word, instruction) in words.iter_mut().zip(SETUP.iter().chain(code)) {
        *word = instruction.to_be_bytes();
    }
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    machine.run((SETUP.len() + code.len()) as u32).unwrap();
    *machine.cpu().registers()
}

#[test]
fn register_masks_and_zero_length() {
    let r = run(
        b'E',
        &[
            0xad0a_0000, // set every address bit
            0xad0a_0010,
            0xad0a_0014,
            0xad0a_0008,
            0xad0b_0004, // one byte rounds down to zero
            0x8d10_0000,
            0x8d11_0010,
            0x8d12_0014,
            0x8d13_0008,
            0x8d14_000c, // idle
            0xad0a_0004, // maximum length
            0x8d15_0004,
            0x8d16_000c,
            0x8d37_0008, // MI_INTR
        ],
    );
    assert_eq!(
        &r[16..24],
        &[0xff_fff8, 0x3fff, 15, 1, 0, 0x3fff8, 0x4000_0000, 0]
    );
}

#[test]
fn two_buffers_keep_order_and_each_completion_latches_an_interrupt() {
    let mut code = vec![
        PUSH_8,
        PUSH_16,
        PUSH_32,     // third transfer cannot overwrite either slot
        0x9d10_000c, // lwu s0, AI_STATUS
        0x8d11_0004, // first buffer
    ];
    let start = code.len();
    code.push(START);
    // NTSC. ceil(bytes / 4 * 1501 * 93_750_000 / 48_681_812) guest ticks.
    code.resize(start + 5782 - 1, 0);
    code.extend([
        0x8d32_0008, // immediately before first interrupt
        0x8d33_0008, // just after
        0x9d14_000c, // FIFO now has room
        0x8d15_0004, // second buffer
        ACK,
        0x8d36_0008,
    ]);
    code.resize(start + 11563, 0);
    code.push(0x8d17_0004); // halfway through the second buffer
    code.resize(start + 17344, 0);
    code.extend([
        0x8d38_0008, // interrupt on empty
        0x8d19_0004,
        0x9d1a_000c,
        0x3c1b_bfc0,
        0xaf60_07c0, // also raise SI
        0x8d3c_0008,
        0xad0a_000c, // any write to AI_STATUS clears only AI
        0x8d3d_0008,
    ]);
    let r = run(b'E', &code);
    assert_eq!(&r[16..24], &[0xc000_0001, 8, 0, 4, 0x4000_0000, 16, 0, 8]);
    assert_eq!(&r[24..27], &[4, 0, 0]);
    assert_eq!(&r[28..30], &[6, 2]);
}

#[test]
fn regional_clocks_round_once_for_the_entire_stream() {
    for (country, ticks) in [(b'E', 23125), (b'P', 22671), (b'B', 23151)] {
        let mut code = vec![
            0xad0a_0010, // queue at a different DAC divisor while paused
            PUSH_32,
            0xad0f_0010, // select divisor 1501 before starting
            START,
        ];
        let start = code.len() - 1;
        code.resize(start + ticks - 1, 0);
        code.extend([0x8d30_0008, 0x8d31_0008, 0x8d12_0004]);
        assert_eq!(&run(country, &code)[16..19], &[0, 4, 0]);
    }
}

#[test]
fn pause_preserves_partial_transfers_and_resume_makes_progress() {
    let mut code = vec![START, PUSH_8];
    code.resize(1 + 1000, 0); // 1000 active ticks including the length store
    code.push(PAUSE);
    code.resize(10000, 0);
    code.extend([0x8d10_0004, 0x8d31_0008]); // still pending
    let resumed = code.len();
    code.push(START);
    code.resize(resumed + 4782 - 1, 0);
    code.extend([0x8d32_0008, 0x8d33_0008, 0x8d14_0004]);
    assert_eq!(&run(b'E', &code)[16..21], &[8, 0, 0, 4, 0]);
}
