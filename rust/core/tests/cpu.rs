//! Exercise the public machine interface with short, big-endian MIPS programs.
use frogn64_core::{Fault, Machine, RAM_SIZE, Stop};

const ENTRY: u32 = 0x8000_0400;
const DATA: [u8; 16] = [
    0x81, 0x92, 0xa3, 0xb4, 0xc5, 0xd6, 0xe7, 0xf8, 0x09, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x6f, 0x70,
];

fn program(words: &[u32]) -> Vec<u8> {
    let mut rom = vec![0; 0x1210];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    for (dst, ins) in rom[0x1000..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
        dst.copy_from_slice(&ins.to_be_bytes());
    }
    // With direct boot these fixtures land at 0x80000500 and 0x80000600.
    rom[0x1100..0x1110].copy_from_slice(&DATA);
    rom[0x1200..].fill(0x55);
    rom
}

fn execute(words: &[u32]) -> [u64; 32] {
    let rom = program(words);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    machine.run(words.len() as u32).unwrap();
    *machine.cpu().registers()
}

#[test]
fn word_arithmetic_sign_extends_but_doubleword_arithmetic_does_not_truncate() {
    let r = execute(&[
        0x2400_0001, // addiu zero,zero,1
        0x3c01_7fff, // lui r1,0x7fff
        0x3421_ffff, // ori r1,r1,0xffff
        0x2422_0001, // addiu r2,r1,1
        0x6423_0001, // daddiu r3,r1,1
        0x2844_0000, // slti r4,r2,0
        0x2c65_ffff, // sltiu r5,r3,-1
        0x0003_303c, // dsll32 r6,r3,0
        0x0006_3fff, // dsra32 r7,r6,31
    ]);
    assert_eq!(r[0], 0);
    assert_eq!(r[2], 0xffff_ffff_8000_0000);
    assert_eq!(r[3], 0x8000_0000);
    assert_eq!(&r[4..6], &[1, 1]);
    assert_eq!(r[6], 1 << 63);
    assert_eq!(r[7], u64::MAX);
}

#[test]
fn delay_slots_survive_budget_boundaries_and_likely_annuls_only_on_miss() {
    let rom = program(&[
        0x2401_0003, // addiu r1,zero,3
        0x2421_ffff, // loop: addiu r1,r1,-1
        0x1420_fffe, // bne r1,zero,loop
        0x2442_0001, // addiu r2,r2,1 (always runs)
        0x5442_0001, // bnel r2,r2,+1 (never taken)
        0x0000_000d, // break (annulled)
        0x5000_0002, // beql zero,zero,+2
        0x2442_0004, // addiu r2,r2,4 (runs)
        0x0000_000d, // break (skipped)
    ]);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(3).unwrap();
    assert!(m.cpu().in_delay_slot());
    assert_eq!(m.cpu().pc(), ENTRY + 12);
    m.run(0).unwrap();
    assert_eq!(m.cpu().retired(), 3);
    m.run(1).unwrap();
    assert_eq!(m.cpu().pc(), ENTRY + 4);
    assert!(!m.cpu().in_delay_slot());
    m.run(9).unwrap();
    assert_eq!(m.cpu().registers()[2], 7);
    assert_eq!(m.cpu().pc(), ENTRY + 36);
    assert_eq!(m.cpu().retired(), 13);
}

#[test]
fn jal_links_past_its_slot_and_jr_returns_after_its_own_slot() {
    let rom = program(&[
        0x0c00_0104, // jal 0x80000410
        0x27e1_0000, // addiu r1,ra,0
        0x0000_000d, // break at return address
        0,
        0x03e0_0008, // jr ra
        0x2402_0001, // addiu r2,zero,1
    ]);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    let stop = m.run(5).unwrap_err();
    assert_eq!(stop.pc, ENTRY + 8);
    assert_eq!(stop.fault, Fault::Break);
    assert!(!stop.delay_slot);
    assert_eq!(m.cpu().registers()[1], 0xffff_ffff_8000_0408);
    assert_eq!(m.cpu().registers()[2], 1);
}

#[test]
fn faults_preserve_the_offending_pc_and_delay_slot() {
    let mut ram = vec![0; RAM_SIZE];
    for (ins, fault) in [
        (0x0000_000c, Fault::Syscall),
        (0x0000_0001, Fault::Unsupported(0x0000_0001)),
        (0x8c22_0001, Fault::Alignment(0x8000_0001)),
        (0x8c02_0000, Fault::Unmapped(0)),
        (0x2022_ffff, Fault::Overflow), // addi r2,r1,-1 with r1 = INT_MIN
    ] {
        let rom = program(&[0x3c01_8000, 0x1000_0002, ins]);
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        let expected = Stop {
            pc: ENTRY + 8,
            delay_slot: true,
            fault,
        };
        assert_eq!(m.run(10), Err(expected));
        assert_eq!(m.run(1), Err(expected));
        assert_eq!(m.cpu().retired(), 2);
        assert_eq!(m.cpu().registers()[2], 0);
    }
}

#[test]
fn multiply_divide_keep_both_halves_and_signed_remainders() {
    let r = execute(&[
        0x2401_fff9, // addiu r1,zero,-7
        0x2402_0003, // addiu r2,zero,3
        0x0022_001a, // div r1,r2
        0x0000_1812, // mflo r3
        0x0000_2010, // mfhi r4
        0x0022_0019, // multu r1,r2
        0x0000_2812, // mflo r5
        0x0000_3010, // mfhi r6
        0x0022_001c, // dmult r1,r2
        0x0000_3812, // mflo r7
        0x0000_4010, // mfhi r8
        0x0022_001d, // dmultu r1,r2
        0x0000_4812, // mflo r9
        0x0000_5010, // mfhi r10
    ]);
    assert_eq!(&r[3..5], &[(-2i64) as u64, u64::MAX]);
    let negative_21 = (-21i64) as u64;
    assert_eq!(&r[5..7], &[negative_21, 2]);
    assert_eq!(&r[7..9], &[negative_21, u64::MAX]);
    assert_eq!(&r[9..11], &[negative_21, 2]);
}

#[test]
fn big_endian_loads_share_data_across_cached_and_uncached_aliases() {
    let r = execute(&[
        0x3c01_8000, // lui r1,0x8000
        0x8022_0500, // lb r2,0x500(r1)
        0x9023_0500, // lbu r3,0x500(r1)
        0x8424_0502, // lh r4,0x502(r1)
        0x9425_0502, // lhu r5,0x502(r1)
        0x8c26_0500, // lw r6,0x500(r1)
        0x9c27_0500, // lwu r7,0x500(r1)
        0xdc28_0500, // ld r8,0x500(r1)
        0xfc28_0600, // sd r8,0x600(r1)
        0x3c01_a000, // lui r1,0xa000
        0xdc29_0600, // ld r9,0x600(r1)
    ]);
    assert_eq!(&r[2..4], &[0xffff_ffff_ffff_ff81, 0x81]);
    assert_eq!(&r[4..6], &[0xffff_ffff_ffff_a3b4, 0xa3b4]);
    assert_eq!(&r[6..8], &[0xffff_ffff_8192_a3b4, 0x8192_a3b4]);
    assert_eq!(r[8], 0x8192_a3b4_c5d6_e7f8);
    assert_eq!(r[9], r[8]);
}

#[test]
fn unaligned_pairs_merge_each_offset_without_touching_adjacent_bytes() {
    let mut ram = vec![0; RAM_SIZE];
    for (width, load_l, load_r, store_l, store_r) in [
        (4, 34u32, 38u32, 42u32, 46u32), // LWL/LWR, SWL/SWR
        (8, 26, 27, 44, 45),             // LDL/LDR, SDL/SDR
    ] {
        for offset in 0..width {
            let mem = |op: u32, at: usize| op << 26 | 1 << 21 | 2 << 16 | (at + offset) as u32;
            let rom = program(&[
                0x3c01_8000,
                0x2402_ffff,
                mem(load_l, 0x500),
                mem(load_r, 0x500 + width - 1),
                mem(store_l, 0x600),
                mem(store_r, 0x600 + width - 1),
            ]);
            let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
            m.run(6).unwrap();
            let mut expected = [0x55; 16];
            let range = offset..offset + width;
            expected[range.clone()].copy_from_slice(&DATA[range.clone()]);
            assert_eq!(&m.ram()[0x600..0x610], &expected);
            let value = if width == 4 {
                i32::from_be_bytes(DATA[range].try_into().unwrap()) as u64
            } else {
                u64::from_be_bytes(DATA[range].try_into().unwrap())
            };
            assert_eq!(m.cpu().registers()[2], value);
        }
    }
}

#[test]
fn vi_scanout_handles_both_pixel_formats_and_rejects_out_of_range_frames() {
    let mut rom = program(&[
        0x3c01_a440, // VI base
        0x2402_0500,
        0xac22_0004, // origin
        0x2402_0002,
        0xac22_0008, // width
        0xac22_0000, // RGBA5551
        0x2402_0004,
        0xac22_0028, // four half-lines
        0x2402_0400,
        0xac22_0034, // 1.0 vertical scale
        0x2402_0003,
        0xac22_0000, // RGBA8888
        0x3c02_0040,
        0xac22_0004, // origin past RDRAM
    ]);
    rom[0x1100..0x1108].copy_from_slice(&[0xf8, 1, 7, 0xc1, 0, 0x3f, 0xff, 0xff]);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    assert!(m.frame().is_none());
    m.run(10).unwrap();
    let frame = m.frame().unwrap();
    assert_eq!((frame.width(), frame.height()), (2, 2));
    assert_eq!(frame.pixel(0, 0), Some(0xff00_00ff));
    assert_eq!(frame.pixel(1, 0), Some(0xff00_ff00));
    assert_eq!(frame.pixel(0, 1), Some(0xffff_0000));
    assert_eq!(frame.pixel(1, 1), Some(0xffff_ffff));
    assert_eq!(frame.pixel(2, 0), None);
    assert_eq!(frame.pixel(0, 2), None);
    m.run(2).unwrap();
    assert_eq!(m.frame().unwrap().pixel(0, 0), Some(0xff07_01f8));
    assert_eq!(m.frame().unwrap().pixel(1, 1), Some(0xff6f_5e4d));
    m.run(2).unwrap();
    assert!(m.frame().is_none());
}

#[test]
fn conditional_stores_consume_the_reservation_and_return_a_success_flag() {
    let r = execute(&[
        0x3c01_8000, // lui r1,0x8000
        0xc022_0500, // ll r2,0x500(r1)
        0x2442_0001, // addiu r2,r2,1
        0xe022_0500, // sc r2,0x500(r1)
        0xe023_0500, // sc r3,0x500(r1) without another LL
        0x9c24_0500, // lwu r4,0x500(r1)
        0xd025_0508, // lld r5,0x508(r1)
        0x64a5_ffff, // daddiu r5,r5,-1
        0xf025_0508, // scd r5,0x508(r1)
        0xf026_0508, // scd r6,0x508(r1) without another LLD
        0xdc27_0508, // ld r7,0x508(r1)
    ]);
    assert_eq!(&r[2..5], &[1, 0, 0x8192_a3b5]);
    assert_eq!(&r[5..8], &[1, 0, 0x091a_2b3c_4d5e_6f6f]);
}

#[test]
fn failed_conditional_stores_still_validate_the_address() {
    let mut ram = vec![0; RAM_SIZE];
    for (ins, expected) in [
        (0xe022_0001, Fault::Alignment(0x8000_0001)),
        (0xf022_0004, Fault::Alignment(0x8000_0004)),
        (0xe002_0000, Fault::Unmapped(0)),
    ] {
        let rom = program(&[0x3c01_8000, ins]);
        let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        assert_eq!(machine.run(2).unwrap_err().fault, expected);
    }
}
