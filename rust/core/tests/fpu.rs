//! Exercise COP1 using encoded guest programs. The CPU's FPR bank stays private.
use frogn64_core::{Fault, Machine, RAM_SIZE};
const S: u32 = 16;
const D: u32 = 17;
const W: u32 = 20;
const L: u32 = 21;
const BASE: u32 = 0x3c01_8000;
const DATA: usize = 0x1200; // mapped to guest address 0x8000_0600
const VECTOR: u32 = 0x8000_0180;

fn cop(rs: u32, rt: u32, fs: u32) -> u32 {
    0x4400_0000 | rs << 21 | rt << 16 | fs << 11
}
fn fp(fmt: u32, ft: u32, fs: u32, fd: u32, op: u32) -> u32 {
    cop(fmt, ft, fs) | fd << 6 | op
}
fn image(code: &[u32], data: &[u64]) -> Vec<u8> {
    let mut rom = vec![0; DATA + data.len() * 8];
    rom[..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    for (chunk, ins) in rom[0x1000..DATA]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(code)
    {
        chunk.copy_from_slice(&ins.to_be_bytes());
    }
    for (chunk, value) in rom[DATA..].as_chunks_mut::<8>().0.iter_mut().zip(data) {
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    rom
}
fn run(code: &[u32], data: &[u64]) -> [u64; 32] {
    let rom = image(code, data);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    *m.cpu().registers()
}

#[test]
fn transfers_preserve_pairs_under_fr_changes_and_big_endian_memory() {
    let r = run(
        &[
            BASE,
            0xd422_0600, // ldc1 f2,0x600(r1)
            0xc423_0608, // lwc1 f3,0x608(r1)
            cop(0, 2, 2),
            cop(0, 3, 3), // mfc1
            0x3c04_3000,
            0x4084_6000,  // mtc0 r4,Status (FR=0)
            cop(0, 5, 3), // upper word of f2
            cop(4, 3, 3), // mtc1 r3,f3
            cop(1, 6, 2), // dmfc1 r6,f2
            0xe423_0610,  // swc1 f3,0x610(r1)
            0xf422_0618,  // sdc1 f2,0x618(r1)
            0x9c27_0610,  // lwu r7,0x610(r1)
            0xdc28_0618,  // ld r8,0x618(r1)
            0x3c04_3400,
            0x4084_6000,  // FR=1
            cop(0, 9, 3), // odd FPR unchanged
            cop(5, 8, 31),
            cop(1, 10, 31), // dmtc1,dmfc1
            cop(2, 11, 0),  // cfc1 FIR
        ],
        &[0x1234_5678_89ab_cdef, 0xfedc_ba98_0000_0000],
    );
    assert_eq!(r[2], 0xffff_ffff_89ab_cdef);
    assert_eq!(r[3], 0xffff_ffff_fedc_ba98);
    assert_eq!(r[5], 0x1234_5678);
    assert_eq!(r[6], 0xfedc_ba98_89ab_cdef);
    assert_eq!(r[7], 0xfedc_ba98);
    assert_eq!((r[8], r[9], r[10], r[11]), (r[6], r[3], r[6], 0xa00));
}

#[test]
fn compare_controls_taken_not_taken_and_annulled_branches() {
    let r = run(
        &[
            BASE,
            0xd420_0600,
            0xd422_0608,
            fp(D, 2, 0, 0, 60), // C.LT.D, true
            cop(8, 1, 0) | 2,   // BC1T
            0x2463_0001,        // delay slot
            0x0000_000d,        // skipped
            cop(8, 2, 0) | 1,   // BC1FL, not taken
            0x0000_000d,        // annulled
            cop(2, 4, 31),
            fp(D, 2, 0, 0, 50), // C.EQ.D, false
            cop(8, 3, 0) | 1,   // BC1TL not taken
            0x0000_000d,
            cop(8, 0, 0) | 2, // BC1F taken
            0x2463_0002,
            0x0000_000d,
            cop(2, 5, 31),
        ],
        &[(-3f64).to_bits(), 3f64.to_bits()],
    );
    assert_eq!(&r[3..6], &[3, 1 << 23, 0]);
}

#[test]
fn fixed_point_rounding_modes_and_precision_conversions() {
    let r = run(
        &[
            BASE,
            0xd420_0600,
            fp(D, 0, 0, 2, 12),
            cop(0, 2, 2), // ROUND.W
            fp(D, 0, 0, 2, 13),
            cop(0, 3, 2), // TRUNC.W
            fp(D, 0, 0, 2, 14),
            cop(0, 4, 2), // CEIL.W
            fp(D, 0, 0, 2, 15),
            cop(0, 5, 2), // FLOOR.W
            fp(D, 0, 0, 2, 8),
            cop(1, 6, 2), // ROUND.L
            fp(D, 0, 0, 2, 9),
            cop(1, 7, 2), // TRUNC.L
            fp(D, 0, 0, 2, 10),
            cop(1, 8, 2), // CEIL.L
            fp(D, 0, 0, 2, 11),
            cop(1, 9, 2), // FLOOR.L
            0x240a_0003,
            cop(6, 10, 31), // CTC1, round toward -infinity
            fp(D, 0, 0, 2, 36),
            cop(0, 11, 2),
            cop(2, 12, 31),
            fp(W, 0, 2, 4, 32),
            cop(0, 13, 4),
            fp(S, 0, 4, 6, 33),
            cop(1, 14, 6),
            fp(D, 0, 6, 8, 37),
            cop(1, 15, 8),
            fp(L, 0, 8, 10, 33),
            cop(1, 16, 10),
            fp(D, 0, 10, 12, 32),
            cop(0, 17, 12),
        ],
        &[(-2.5f64).to_bits()],
    );
    let two = (-2i64) as u64;
    let three = (-3i64) as u64;
    assert_eq!(&r[2..10], &[two, two, two, three, two, two, two, three]);
    assert_eq!((r[11], r[12]), (three, 0x1007)); // inexact + sticky + RM
    assert_eq!(r[13] as u32, (-3f32).to_bits());
    assert_eq!(r[14], (-3f64).to_bits());
    assert_eq!((r[15], r[16], r[17]), (three, r[14], r[13]));
}

#[test]
fn fcsr_controls_arithmetic_rounding_sticky_flags_and_infinity() {
    let r = run(
        &[
            BASE,
            0xc420_0600,
            0xc422_0604, // 1.0, 2^-24
            fp(S, 2, 0, 4, 0),
            cop(0, 2, 4),
            cop(2, 3, 31),
            0x2404_0002,
            cop(6, 4, 31),
            fp(S, 2, 0, 4, 0),
            cop(0, 5, 4), // round up
            fp(S, 6, 0, 4, 3),
            cop(0, 6, 4),
            cop(2, 7, 31), // divide by zero
            fp(S, 0, 0, 4, 1),
            cop(2, 8, 31), // exact subtraction clears causes
            fp(S, 6, 6, 4, 3),
            cop(0, 9, 4),
            cop(2, 10, 31), // zero/zero
            fp(S, 6, 4, 0, 49),
            cop(2, 11, 31), // C.UN.S on quiet NaN
            fp(S, 0, 4, 8, 6),
            cop(0, 12, 8), // MOV.S preserves it
        ],
        &[0x3f80_0000_3380_0000],
    );
    assert_eq!((r[2], r[3]), (0x3f80_0000, 0x1004));
    assert_eq!(r[5], 0x3f80_0001);
    assert_eq!(&r[6..9], &[0x7f80_0000, 0x8026, 0x26]);
    assert_eq!(r[9], 0x7fbf_ffff);
    assert_eq!(r[10], 0x1_0066);
    assert_eq!(r[11], 0x0080_0066);
    assert_eq!(r[12], r[9]);
}

#[test]
fn trap_does_not_overwrite_destination_and_cu1_precedes_alignment() {
    // Install a four-instruction handler to capture cause, EPC, FCR31 and f4.
    let vector = [
        (0x4005_6800u64 << 32) | 0x4006_7000,
        (u64::from(cop(2, 7, 31)) << 32) | u64::from(cop(0, 8, 4)),
    ];
    let mut setup = vec![BASE, 0xdc22_0600, 0xfc22_0180, 0xdc22_0608, 0xfc22_0188];
    let mut data = vector.to_vec();
    data.push(0x3f80_0000_3f00_0000);
    setup.extend([
        0xc420_0610,
        0xc424_0614,
        0x2403_0400,
        cop(6, 3, 31),
        0x1000_0001, // BEQ
        fp(S, 2, 0, 4, 3),
    ]); // DIV.S in delay slot, trap enabled
    let r = run_with_handler(&setup, &data, 4);
    assert_eq!(r[5] as u32, 0x8000_003c);
    assert_eq!(r[6] as u32, 0x8000_0400 + 9 * 4);
    assert_eq!(r[7], 0x8400);
    assert_eq!(r[8], 0x3f00_0000);
    setup.truncate(5);
    setup.extend([0x4080_6000, 0xc420_0601]); // CU1 clear and unaligned
    let r = run_with_handler(&setup, &data, 2);
    assert_eq!(r[5], 0x1000_002c);
    assert_eq!(r[6] as u32, 0x8000_0400 + 6 * 4);
}

fn run_with_handler(code: &[u32], data: &[u64], steps: u32) -> [u64; 32] {
    let rom = image(code, data);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    assert_eq!(m.cpu().pc(), VECTOR);
    m.run(steps).unwrap();
    *m.cpu().registers()
}

#[test]
fn floating_load_and_store_faults_match_integer_memory_checks() {
    for ins in [0xc420_0601, 0xd420_0601, 0xe420_0601, 0xf420_0601] {
        let rom = image(&[BASE, ins], &[]);
        let mut ram = vec![0; RAM_SIZE];
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        assert_eq!(m.run(2).unwrap_err().fault, Fault::Alignment(0x8000_0601));
    }
}

#[test]
fn deterministic_normal_inputs_match_host_in_both_precisions() {
    // Keep all results normal so the host is an IEEE round-to-nearest oracle
    // independent of the VR4300's special denormal and NaN handling.
    let mut seed = 0x49b0_dafe_cafe_7513u64;
    let mut next = || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };
    for fmt in [S, D] {
        let data: Vec<u64> = (0..8192)
            .map(|_| {
                let raw = next();
                if fmt == S {
                    (raw & 0x807f_ffff) | ((70 + next() % 114) << 23)
                } else {
                    (raw & 0x800f_ffff_ffff_ffff) | ((530 + next() % 980) << 52)
                }
            })
            .collect();
        let mut code = vec![BASE, 0xd420_0600, 0xd422_0608];
        for op in [0, 1, 2, 3, 5, 4, 7] {
            // SQRT uses the previous ABS result. Capture every output with DMFC1.
            let fs = if op == 4 { 4 } else { 0 };
            let ft = if op < 4 { 2 } else { 0 };
            code.extend([fp(fmt, ft, fs, 4, op), cop(1, 2 + op, 4)]);
        }
        code.extend([0x0800_0101, 0x2421_0010]); // j 0x80000404 / addiu r1,r1,16
        let rom = image(&code, &data);
        let mut ram = vec![0; RAM_SIZE];
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(1).unwrap();
        for pair in data.as_chunks::<2>().0 {
            m.run(code.len() as u32 - 1).unwrap();
            let r = m.cpu().registers();
            let expected = if fmt == S {
                let a = f32::from_bits(pair[0] as u32);
                let b = f32::from_bits(pair[1] as u32);
                [a + b, a - b, a * b, a / b, a.abs().sqrt(), a.abs(), -a]
                    .map(|x| u64::from(x.to_bits()))
            } else {
                let a = f64::from_bits(pair[0]);
                let b = f64::from_bits(pair[1]);
                [a + b, a - b, a * b, a / b, a.abs().sqrt(), a.abs(), -a].map(f64::to_bits)
            };
            let actual = [r[2], r[3], r[4], r[5], r[6], r[7], r[9]];
            assert_eq!(actual, expected, "format {fmt} inputs {pair:X?}");
        }
    }
}

#[test]
fn flush_to_zero_overflow_and_unsupported_denormals_are_distinct() {
    let r = run(
        &[
            BASE,
            0xc420_0600,
            0xc422_0604, // min and max single
            0x3c02_0100,
            cop(6, 2, 31), // CTC1 flush denormal results
            fp(S, 0, 0, 4, 2),
            cop(2, 3, 31),
            cop(0, 4, 4),
            fp(S, 2, 2, 6, 2),
            cop(2, 5, 31),
            cop(0, 6, 6),
            0x2407_0001,
            cop(6, 7, 31), // round toward zero
            fp(S, 2, 2, 6, 2),
            cop(0, 8, 6),
        ],
        &[0x0080_0000_7f7f_ffff],
    );
    assert_eq!((r[3], r[4]), (0x0100_300c, 0));
    assert_eq!((r[5], r[6]), (0x0100_501c, 0x7f80_0000));
    assert_eq!(r[8], 0x7f7f_ffff);
    let code = [
        BASE,
        0xdc22_0600,
        0xfc22_0180, // install CFC1 handler
        0x2402_0001,
        cop(4, 2, 0), // denormal operand
        fp(S, 0, 0, 4, 0),
    ];
    let r = run_with_handler(&code, &[u64::from(cop(2, 3, 31)) << 32], 1);
    assert_eq!(r[3], 0x20000);
}
