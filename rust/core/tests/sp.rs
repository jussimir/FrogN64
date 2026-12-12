//! Exercise the SP and RDRAM interface solely through MIPS guest instructions.
use frogn64_core::{EXPANDED_RAM_SIZE, Fault, Machine, RAM_SIZE};

const ENTRY: u32 = 0x8000_0400;
const SOURCE: usize = 0x1000;
const DEST: usize = 0x3000;

fn rom(code: &[u32]) -> Vec<u8> {
    let mut rom = vec![0; 0x4000];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    for (word, ins) in rom[0x1000..].as_chunks_mut::<4>().0.iter_mut().zip(code) {
        word.copy_from_slice(&ins.to_be_bytes());
    }
    let pos = 0x1000 + SOURCE - 0x400;
    for (i, byte) in rom[pos..pos + 4096].iter_mut().enumerate() {
        *byte = ((i + 1) ^ (i >> 8)) as u8;
    }
    rom
}

fn dma(code: &mut Vec<u32>, sp: u32, dram: u32, descriptor: u32, trigger: u32) {
    code.push(0x3c01_a404);
    for (value, offset) in [(sp, 0), (dram, 4), (descriptor, trigger)] {
        code.extend([
            0x3c02_0000 | value >> 16,      // lui r2
            0x3442_0000 | (value & 0xffff), // ori r2
            0xac22_0000 | offset,           // sw r2,offset(r1)
        ]);
    }
}

#[test]
fn read_write_dma_round_to_words_and_expose_completed_registers() {
    let mut code = vec![];
    dma(&mut code, 0x2107, 0xff00_1003, 0, 8);
    code.extend([
        0x8c23_0000, // MEM_ADDR
        0x8c24_0004, // DRAM_ADDR
        0x8c25_0008, // RD_LEN
        0x8c26_000c, // WR_LEN
        0x8c27_0014, // FULL
        0x8c28_0018, // BUSY
        0xac20_0000, // stage another address, no DMA yet
        0x8c29_0000,
        0x3c0a_a430,
        0x8d4b_0008, // MI_INTR
    ]);
    dma(&mut code, 0x100, DEST as u32, 7, 12);
    let image = rom(&code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(&image[..], &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    assert_eq!(
        &m.cpu().registers()[3..10],
        &[0x108, 0x1008, 0xff8, 0xff8, 0, 0, 0x108]
    );
    assert_eq!(m.cpu().registers()[11], 0); // DMA does not assert SP interrupt.
    assert_eq!(&m.ram()[DEST..DEST + 8], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&m.ram()[DEST + 8..DEST + 16], &[0; 8]);
}

#[test]
fn strided_rows_skip_only_in_rdram_and_wrap_within_dmem() {
    let mut code = vec![];
    // Three 16-byte rows with a gap of 8 RDRAM bytes. Cross the end of DMEM.
    dma(&mut code, 0xff8, SOURCE as u32, 0x0080_2008, 8);
    code.extend([
        0x8c23_0000,
        0x8c24_0004,
        0x8c25_0008,
        0x3c06_a400,
        0x8cc7_1000,
    ]);
    // Use a different stride on writeback.
    dma(&mut code, 0xff8, DEST as u32, 0x0100_200f, 12);
    let image = rom(&code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(&image[..], &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    assert_eq!(&m.cpu().registers()[3..6], &[0x28, 0x1040, 0x0080_0ff8]);
    assert_eq!(m.cpu().registers()[7], 0); // IMEM untouched.
    for i in 0..3 {
        let at = DEST + i * 32;
        let src = SOURCE + i * 24;
        assert_eq!(&m.ram()[at..at + 16], &m.ram()[src..src + 16]);
        assert_eq!(&m.ram()[at + 16..at + 32], &[0; 16]);
    }
}

#[test]
fn ipl3_imem_clear_and_multibank_sized_dma_do_not_mirror_rdram_or_dmem() {
    let mut code = vec![];
    dma(&mut code, 0x1000, SOURCE as u32, 0xfff, 8);
    dma(&mut code, 0x1000, DEST as u32, 0x1fff, 12); // 8192 bytes
    dma(&mut code, 0x1000, 0x0080_1000, 0xfff, 8); // unmapped, no mirroring
    dma(&mut code, 0x1000, 0x5000, 0xfff, 12);
    code.extend([0x3c03_a400, 0x9c64_0000, 0x3c05_a470, 0x8ca6_000c]);
    let image = rom(&code);
    for size in [RAM_SIZE, EXPANDED_RAM_SIZE] {
        let mut ram = vec![0; size];
        let mut m = Machine::boot(&image[..], &mut ram).unwrap();
        m.run(code.len() as u32).unwrap();
        assert_eq!(&m.ram()[DEST..DEST + 4096], &m.ram()[SOURCE..SOURCE + 4096]);
        assert_eq!(
            &m.ram()[DEST + 4096..DEST + 8192],
            &m.ram()[SOURCE..SOURCE + 4096]
        );
        assert_eq!(&m.ram()[0x5000..0x6000], &[0; 4096]);
        assert_eq!(m.cpu().registers()[4], 0x8037_1240); // DMEM header intact
        assert_eq!(m.cpu().registers()[6], 0x14); // RI_SELECT
    }
}

#[test]
fn partial_rdram_access_and_24_bit_rollover_are_bounded() {
    let mut code = vec![];
    dma(&mut code, 0, SOURCE as u32, 15, 8);
    dma(&mut code, 0, RAM_SIZE as u32 - 8, 15, 12);
    dma(&mut code, 0, RAM_SIZE as u32 - 8, 15, 8);
    dma(&mut code, 0, DEST as u32, 15, 12);
    dma(&mut code, 0, SOURCE as u32, 15, 8);
    dma(&mut code, 0, 0x00ff_fff8, 15, 12);
    let image = rom(&code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(&image[..], &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    assert_eq!(&m.ram()[DEST..DEST + 8], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&m.ram()[DEST + 8..DEST + 16], &[0; 8]);
    assert_eq!(&m.ram()[..8], &[9, 10, 11, 12, 13, 14, 15, 16]);
}

#[test]
fn status_commands_raise_and_clear_mi_without_starting_rsp() {
    let code = [
        0x3c01_a404,
        0x3c02_a430,
        0x2403_0002,
        0xac43_000c, // MI_MASK enable SP
        0x3c03_0100,
        0x3463_0550,
        0xac23_0010, // SET_SIG7, SIG0, INTBREAK, SSTEP, INTR
        0x8c24_0010,
        0x8c45_0008,
        0x4006_6800, // status, MI_INTR, CP0 Cause
        0x2403_0618,
        0xac23_0010,
        0x8c27_0010,
        0x8c48_0008, // conflicting commands leave SIG0 and INTR intact
        0x3c03_0080,
        0x3463_02a8,
        0xac23_0010, // clear same five
        0x8c29_0010,
        0x8c4a_0008,
        0x400b_6800,
    ];
    let image = rom(&code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(&image[..], &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    assert_eq!(
        &m.cpu().registers()[4..12],
        &[0x40e1, 1, 0x400, 0x40e1, 1, 1, 0, 0]
    );
}

#[test]
fn semaphore_and_pc_are_visible_and_unimplemented_execution_stops() {
    let code = [
        0x3c01_a404,
        0x3c02_a408,
        0x8c23_001c,
        0x8c24_001c,
        0xac24_001c,
        0x8c25_001c,
        0x2406_1237,
        0xac46_0000,
        0x8c47_0000, // SP_PC word aligned
        0x2408_0001,
        0xac28_0010, // CLEAR_HALT
    ];
    let image = rom(&code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(&image[..], &mut ram).unwrap();
    let stop = m.run(code.len() as u32).unwrap_err();
    assert_eq!(stop.pc, ENTRY + 40);
    assert_eq!(stop.fault, Fault::RspStart(0x234));
    assert_eq!(&m.cpu().registers()[3..6], &[0, 1, 0]);
    assert_eq!(m.cpu().registers()[7], 0x234);
}

#[test]
fn mirrored_sp_memory_preserves_bank_and_reservations() {
    let code = [
        0x3c01_a403, // final SP memory mirror
        0x3421_e000,
        0x3c02_8400, // first SP window through KSEG0
        0x2403_1234,
        0xac23_1000,
        0xc044_1000, // LL IMEM alias
        0x2484_0001,
        0xe024_1000, // SC IMEM mirror
        0x8c45_1000,
        0x9c46_0000,
    ];
    let image = rom(&code);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(&image[..], &mut ram).unwrap();
    m.run(code.len() as u32).unwrap();
    assert_eq!(&m.cpu().registers()[4..7], &[1, 0x1235, 0x8037_1240]);
}

#[test]
fn ipl2_handoff_exposes_cart_timings_and_boot_register_commands() {
    let code = [
        0x3c01_a460,
        0x8c22_0014,
        0x8c23_0018,
        0x8c24_001c,
        0x8c25_0020, // PI domain 1 settings
        0x2406_ffff,
        0xac26_002c,
        0xac26_0030,
        0x8c27_002c,
        0x8c28_0030, // domain 2 PGS, RLS fields
        0x3c01_a430,
        0x2406_2514,
        0xac26_0000,
        0x8c29_0000, // set three MI mode flags
        0x2406_1a80,
        0xac26_0000,
        0x8c2a_0000, // clear three flags, acknowledge DP
        0x3c01_a450,
        0xac20_000c,
        0x8c2b_000c, // acknowledge AI
    ];
    let mut ram = vec![0; RAM_SIZE];
    for width in [1, 2, 4] {
        let mut image = rom(&code);
        for word in image.chunks_exact_mut(width) {
            word.reverse();
        }
        let mut m = Machine::boot(&image[..], &mut ram).unwrap();
        m.run(code.len() as u32).unwrap();
        assert_eq!(&m.cpu().registers()[2..6], &[0x40, 0x12, 7, 3]);
        assert_eq!(&m.cpu().registers()[7..12], &[15, 3, 0x394, 0, 0]);
    }
}
