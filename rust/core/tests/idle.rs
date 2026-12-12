//! Compare long runs against single steps at the same guest-visible boundaries.
use frogn64_core::{Fault, Machine, RAM_SIZE, Stop};

const BODY: u32 = 0x8000_0480;
const ERET: u32 = 0x4200_0018;
const TIMER: [u32; 5] = [
    0x3401_8001,
    0x4081_6000, // enable timer interrupts
    0x2401_0bb8,
    0x4081_5800, // Compare = 3000
    0x4080_4800, // Count = 0 on instruction 37, just before the branch
];

fn image(setup: &[u32], handler: &[u32]) -> Vec<u8> {
    let mut code = vec![0x3c1a_8000]; // k0 = 0x80000000
    for (i, &ins) in handler.iter().enumerate() {
        code.extend([
            0x3c1b_0000 | (ins >> 16),
            0x377b_0000 | (ins & 0xffff),
            0xaf5b_0180 + i as u32 * 4, // sw k1,0x180+4*i(k0)
        ]);
    }
    assert!(code.len() <= 32);
    code.resize(32, 0);
    code.extend_from_slice(setup);
    code.extend([0x1000_ffff, 0]); // b . / nop
    let mut rom = vec![0; 0x1000];
    rom[..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom.extend(code.into_iter().flat_map(u32::to_be_bytes));
    rom
}

#[derive(Debug, PartialEq)]
struct State {
    stop: Option<Stop>,
    pc: u32,
    delay: bool,
    retired: u64,
    fields: u64,
    regs: [u64; 32],
}

fn compare(rom: &[u8], budgets: &[u32]) -> State {
    let run = |single_step| {
        let mut ram = vec![0; RAM_SIZE];
        let mut m = Machine::boot(rom, &mut ram).unwrap();
        let mut states = vec![];
        for &n in budgets {
            let result = if single_step {
                (0..n).try_for_each(|_| m.run(1))
            } else {
                m.run(n)
            };
            states.push(State {
                stop: result.err(),
                pc: m.cpu().pc(),
                delay: m.cpu().in_delay_slot(),
                retired: m.cpu().retired(),
                fields: m.vi_fields(),
                regs: *m.cpu().registers(),
            });
        }
        states
    };
    let mut batch = run(false);
    assert_eq!(batch, run(true));
    batch.pop().unwrap()
}

#[test]
fn odd_and_even_budgets_resume_at_either_half_of_the_loop() {
    let rom = image(&[0x2402_0123], &[]);
    let s = compare(&rom, &[33, 32_001, 0, 32_000, 35_999, 1]);
    assert_eq!(s.stop, None);
    assert_eq!((s.pc, s.delay, s.retired), (BODY + 8, true, 100_034));
    assert_eq!(s.regs[2], 0x123);
}

#[test]
fn count_compare_interrupts_before_the_nop_and_replays_the_branch() {
    let rom = image(
        &TIMER,
        &[
            0x4008_4800,
            0x4009_6800,
            0x400a_7000, // Count, Cause, EPC
            0x4080_5800,
            0x256b_0001,
            ERET, // clear IP7, increment r11
        ],
    );
    // The branch retires on cycle 6036. The timer wins over the NOP.
    let s = compare(&rom, &[38, 5997, 1, 1, 100_000]);
    assert_eq!(s.stop, None);
    assert_eq!(s.regs[8], 3000);
    assert_eq!(s.regs[9] as u32, 0x8000_8000);
    assert_eq!(s.regs[10] as u32, BODY + 20);
    assert_eq!(s.regs[11], 1);
}

#[test]
fn vi_fields_advance_whether_or_not_the_mi_mask_allows_interrupts() {
    for enabled in [false, true] {
        let setup = [
            0x3c01_a440,
            0x3c02_a430, // VI and MI bases
            0x3403_0401,
            0x4083_6000, // IM2 and IE
            0x2403_0006,
            0xac23_0018, // VI_V_SYNC = 6
            0x2403_0002,
            0xac23_000c, // VI_INTR = 2
            if enabled { 0x2403_0080 } else { 0x2403_0040 },
            0xac43_000c, // MI_INTR_MASK
        ];
        let handler = [
            0x4008_4800,
            0x4009_6800,
            0x400a_7000, // Count, Cause, EPC
            0x256b_0001,
            0x8c4c_0008,
            0xac20_0010,
            ERET, // count, read MI_INTR, ack VI
        ];
        let s = compare(&image(&setup, &handler), &[43, 5921, 94_036]);
        assert_eq!(s.stop, None);
        assert_eq!((s.retired, s.fields), (100_000, 5));
        assert_eq!(s.regs[11], if enabled { 6 } else { 0 });
        if enabled {
            assert_eq!(s.regs[9] & 0xff00, 0x400);
            assert_eq!(s.regs[10] as u32, BODY + 40);
            assert_eq!(s.regs[12], 8);
        }
    }
}

#[test]
fn handler_replacing_the_nop_with_a_break_stops_in_the_delay_slot() {
    let handler = [
        0x400a_7000,
        0x240b_000d,
        0xad4b_0004, // store BREAK at EPC + 4
        0x4080_5800,
        ERET,
    ];
    // Resume at the branch immediately after ERET, with its slot now changed.
    let s = compare(&image(&TIMER, &handler), &[6041, 100_000]);
    assert_eq!(
        s.stop,
        Some(Stop {
            pc: BODY + 24,
            delay_slot: true,
            fault: Fault::Break
        })
    );
    assert_eq!(s.retired, 6042);
}

// Queue 8 and 24 bytes, then enable NTSC AI on instruction 48. A nonzero
// Compare masks AI at the MI and lets the timer sample the queue mid-transfer.
fn audio_trace(compare: u32, checkpoints: &[u32]) -> Vec<[u64; 32]> {
    let setup = [
        0x3c01_a450,
        0x3c02_a430, // AI and MI
        if compare == 0 {
            0x3403_0020
        } else {
            0x3403_0010
        },
        0xac43_000c, // MI_INTR_MASK
        0x3403_8401,
        0x4083_6000, // IM7, IM2, IE
        0x3403_0000 | compare,
        0x4083_5800,
        0x2403_05dc,
        0xac23_0010, // DACRATE = 1500
        0x2403_0008,
        0xac23_0004,
        0x2403_0018,
        0xac23_0004,
        0x2403_0001,
        0xac23_0008, // AI_CONTROL = 1
    ];
    let handler = [
        0x8c28_0004,
        0x9c29_000c,
        0x8c4a_0008, // AI_LEN, AI_STATUS, MI_INTR
        0x400b_6800,
        0x400c_7000,
        0x400d_4800, // Cause, EPC, Count
        if compare == 0 {
            0xac20_000c
        } else {
            0x4080_5800
        },
        0x25ce_0001,
        ERET, // count IRQs
    ];
    let rom = image(&setup, &handler);
    let mut ram = vec![0; RAM_SIZE];
    let mut reference = vec![0; RAM_SIZE];
    let mut batch = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    let mut scalar = Machine::boot(rom.as_slice(), &mut reference).unwrap();
    let mut trace = vec![];
    let mut previous = 0;
    for &at in checkpoints {
        let steps = at - previous;
        let idle = batch.cpu().idle_instructions();
        batch.run(steps).unwrap();
        scalar.run_scalar(steps).unwrap();
        let (a, b) = (batch.cpu(), scalar.cpu());
        assert_eq!(
            (a.pc(), a.in_delay_slot()),
            (b.pc(), b.in_delay_slot()),
            "step {at}"
        );
        assert_eq!((a.retired(), b.retired()), (u64::from(at), u64::from(at)));
        assert_eq!(a.registers(), b.registers(), "step {at}");
        assert_eq!(b.idle_instructions(), 0);
        // AI is active at the beginning of each long interval.
        // A fallback to scalar execution until AI goes idle must fail here.
        if previous >= 48 && steps > 1000 {
            assert!(a.idle_instructions() > idle, "no AI batching at step {at}");
        }
        previous = at;
        trace.push(*a.registers());
    }
    trace
}

#[test]
fn idle_audio_irq_replays_the_slot_then_completes_the_queued_buffer() {
    // NTSC rounds cumulative DMA time to 5782 and 23125 active ticks.
    let first = 47 + 5782;
    let last = 47 + 23125;
    let r = audio_trace(
        0,
        &[48, first - 1, first, first + 9, last - 1, last, last + 9],
    );
    assert_eq!(r[2][14], 0);
    assert_eq!(&r[3][8..11], &[24, 0x4000_0000, 4]);
    assert_eq!(r[3][11] as u32, 0x8000_0400); // IP2 and BD
    assert_eq!(r[3][12] as u32, BODY + 64);
    assert_eq!(r[3][13], u64::from((first + 5) / 2)); // Count sampled on handler word 6
    assert_eq!(r[3][14], 1);
    assert_eq!(r[5][14], 1);
    assert_eq!(&r[6][8..12], &[0, 0, 4, 0x400]); // empty, IP2 before the branch
    assert_eq!(r[6][12] as u32, BODY + 64);
    assert_eq!(r[6][13], u64::from((last + 5) / 2));
    assert_eq!(r[6][14], 2);
    // Also enter on the NOP and let a single run cross each IRQ boundary.
    let crossed = audio_trace(0, &[49, first + 9, last + 9]);
    assert_eq!(&crossed[1..], &[r[3], r[6]]);
}

#[test]
fn masked_audio_advances_ai_len_before_a_simultaneous_timer_irq() {
    // The timer fires precisely when the queued buffer consumes its first 8 bytes.
    let tick = 47 + 11563;
    let r = audio_trace(tick / 2, &[49, 5829, tick, tick + 9]);
    assert_eq!(r[2][14], 0);
    assert_eq!(&r[3][8..12], &[16, 0x4000_0000, 4, 0x8000]);
    assert_eq!(r[3][12] as u32, BODY + 64);
    assert_eq!(r[3][14], 1);
}
