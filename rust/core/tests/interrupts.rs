//! CP0 and VI/MI tests run entirely as guest code, including vector installation.
use frogn64_core::{Machine, RAM_SIZE};

const BODY: u32 = 0x8000_0480;
const VECTOR: u32 = 0x8000_0180;
const COUNT: u32 = 9;
const COMPARE: u32 = 11;
const STATUS: u32 = 12;
const CAUSE: u32 = 13;
const EPC: u32 = 14;
const ERET: u32 = 0x4200_0018;

fn mfc0(rt: u32, rd: u32) -> u32 {
    0x4000_0000 | rt << 16 | rd << 11
}

fn mtc0(rt: u32, rd: u32) -> u32 {
    0x4080_0000 | rt << 16 | rd << 11
}

fn image(handler: &[u32], body: &[u32]) -> Vec<u8> {
    // The first 32 instructions copy the handler from 0x80000800 to the
    // exception vector. Padding keeps Count's phase independent of its length.
    let mut start = vec![0x3c1a_8000]; // lui k0,0x8000
    for i in 0..handler.len() as u32 {
        start.push(0x8f5b_0800 + i * 4); // lw k1,0x800+4*i(k0)
        start.push(0xaf5b_0180 + i * 4); // sw k1,0x180+4*i(k0)
    }
    assert!(start.len() <= 32);
    let mut rom = vec![0; 0x1500];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[8..12].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    for (offset, words) in [
        (0x1000, start.as_slice()),
        (0x1080, body),
        (0x1400, handler),
    ] {
        for (i, word) in words.iter().enumerate() {
            let at = offset + i * 4;
            rom[at..at + 4].copy_from_slice(&word.to_be_bytes());
        }
    }
    rom
}

#[test]
fn count_wraps_and_compare_only_clears_timer_pending() {
    let code = [
        0x2401_ffff, // addiu r1,zero,-1
        mtc0(0, COMPARE),
        mtc0(1, COUNT),
        mfc0(2, COUNT), // Count rolls over after this instruction
        mfc0(3, COUNT),
        mfc0(4, CAUSE),
        mtc0(1, CAUSE), // only IP0 and IP1 are writable
        mfc0(5, CAUSE),
        mtc0(0, COMPARE),
        mfc0(6, CAUSE),
        mfc0(7, COUNT),
    ];
    let rom = image(&[], &code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(32 + code.len() as u32).unwrap();
    let r = m.cpu().registers();
    assert_eq!(&r[2..4], &[u64::MAX, 0]);
    assert_eq!(&r[4..7], &[0x8000, 0x8300, 0x0300]);
    assert_eq!(r[7], 3);
}

#[test]
fn timer_interrupt_before_a_delay_slot_replays_the_branch_and_slot_once() {
    let handler = [
        mfc0(8, CAUSE),
        mfc0(9, EPC),
        mfc0(10, STATUS),
        mtc0(0, COMPARE),
        0x256b_0001, // addiu r11,r11,1
        ERET,
    ];
    let code = [
        0x3401_8001, // IM7 and IE
        mtc0(1, STATUS),
        0x2402_0003,
        mtc0(2, COMPARE),
        mtc0(0, COUNT),
        0, // Count = 1
        0,
        0, // Count = 2
        0,
        0x1000_0002, // beq zero,zero,+2. Count = 3
        0x2463_0001, // delay slot: addiu r3,r3,1
        0x0000_000d, // break if branch target was lost
        mfc0(4, STATUS),
        mfc0(5, CAUSE),
    ];
    let branch = BODY + 9 * 4;
    let rom = image(&handler, &code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(32 + 10).unwrap();
    assert_eq!(m.cpu().pc(), branch + 4);
    assert!(m.cpu().in_delay_slot());
    m.run(1).unwrap();
    assert_eq!(m.cpu().pc(), VECTOR + 4);
    assert!(!m.cpu().in_delay_slot());
    assert_eq!(m.cpu().registers()[3], 0);
    m.run(handler.len() as u32 - 1).unwrap();
    assert_eq!(m.cpu().pc(), branch);
    let r = m.cpu().registers();
    assert_eq!(r[8] as u32, 0x8000_8000); // Cause.BD and IP7
    assert_eq!(r[9] as u32, branch);
    assert_eq!(r[10], 0x8003); // EXL prevents nesting before Compare is written
    m.run(4).unwrap();
    let r = m.cpu().registers();
    assert_eq!(r[3], 1);
    assert_eq!(r[4], 0x8001);
    assert_eq!(r[5] & 0x8000, 0);
    assert_eq!(r[11], 1);
}

fn vi_program() -> Vec<u8> {
    let handler = [
        mfc0(10, CAUSE),
        mfc0(11, EPC),
        mfc0(12, STATUS),
        0x8c4d_0008, // MI_INTR before acknowledging
        0xac20_0010, // write VI_CURRENT to acknowledge
        0x8c4e_0008, // MI_INTR after acknowledging
        mfc0(15, CAUSE),
        0x8c30_0010, // acknowledgement must not reset the scanline
        0x2631_0001, // addiu r17,r17,1
        ERET,
    ];
    let body = [
        0x3c01_a440, // VI base
        0x3c02_a430, // MI base
        0x2403_0401, // IM2 and IE
        mtc0(3, STATUS),
        0x2403_0006,
        0xac23_0018, // VI_V_SYNC = 6 half-lines
        0x2403_0002,
        0xac23_000c, // VI_INTR = 2
        0x8c26_0010, // wait for nonzero VI_CURRENT
        0x10c0_fffe,
        0,
        0x8c47_0008, // MI_INTR has VI pending, but the MI mask is clear
        mfc0(8, CAUSE),
        0x2403_0080,
        0xac43_000c, // MI_INTR_MASK: enable VI
        0x2529_0001, // EPC points here: addiu r9,r9,1
        mfc0(18, STATUS),
        0x8c53_000c, // read enabled mask
        0x2403_0040,
        0xac43_000c, // disable VI again
        0x8c55_000c, // read disabled mask
        0x8c36_0010, // wait for VI_CURRENT to wrap
        0x16c0_fffe,
        0,
        0x26f7_0001, // addiu r23,r23,1
        0x1000_ffff, // spin
        0,
    ];
    image(&handler, &body)
}

#[test]
fn pending_vi_reaches_ip2_only_when_unmasked_and_current_acknowledges_it() {
    let rom = vi_program();
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(6500).unwrap();
    let r = m.cpu().registers();
    assert_eq!(r[6], 2);
    assert_eq!(r[7], 8);
    assert_eq!(r[8], 0);
    assert_eq!(r[9], 1);
    assert_eq!(r[10], 0x0400);
    assert_eq!(r[11] as u32, BODY + 15 * 4);
    assert_eq!(r[12], 0x0403);
    assert_eq!(&r[13..17], &[8, 0, 0, 2]);
    assert_eq!(r[17], 1);
    assert_eq!(r[18], 0x0401);
    assert_eq!((r[19], r[21]), (8, 0));
    assert_eq!(r[23], 0);
    m.run(13_500).unwrap();
    assert_eq!(m.cpu().registers()[23], 1);
}

#[test]
fn vi_interrupts_and_control_flow_are_independent_of_budget_partitioning() {
    let rom = vi_program();
    let mut ram = vec![0; RAM_SIZE];
    let mut run = |chunk: u32| {
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        let mut left = 20_000;
        while left != 0 {
            let n = left.min(chunk);
            m.run(n).unwrap();
            left -= n;
        }
        let cpu = m.cpu();
        assert_eq!(m.vi_fields(), 1);
        (
            cpu.pc(),
            cpu.in_delay_slot(),
            cpu.retired(),
            *cpu.registers(),
        )
    };
    let single = run(20_000);
    for chunk in [1, 7, 512, 5964] {
        assert_eq!(run(chunk), single, "chunk length {chunk}");
    }
}
