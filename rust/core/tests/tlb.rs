//! Guest code programs CP0 directly and observes the result through memory.
use frogn64_core::{Fault, Machine, RAM_SIZE, Stop};

const ENTRY: u32 = 0x8000_0400;
const VA: u32 = 0x0040_0000;
const TLBR: u32 = 0x4200_0001;
const TLBWI: u32 = 0x4200_0002;
const TLBWR: u32 = 0x4200_0006;
const TLBP: u32 = 0x4200_0008;
const ERET: u32 = 0x4200_0018;

fn program(words: &[u32]) -> Vec<u8> {
    let mut rom = vec![0; 0x1400];
    rom[..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    for (dst, ins) in rom[0x1000..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *dst = ins.to_be_bytes();
    }
    rom
}

fn execute(words: &[u32]) -> [u64; 32] {
    let rom = program(words);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    machine.run(words.len() as u32).unwrap();
    *machine.cpu().registers()
}

fn li(p: &mut Vec<u32>, reg: u32, value: u32) {
    p.push(0x3c00_0000 | reg << 16 | value >> 16);
    p.push(0x3400_0000 | reg << 21 | reg << 16 | value & 0xffff);
}

fn set(p: &mut Vec<u32>, rd: u32, value: u32) {
    li(p, 1, value);
    p.push(0x4081_0000 | rd << 11); // mtc0 r1,rd
}

fn mfc0(rt: u32, rd: u32) -> u32 {
    0x4000_0000 | rt << 16 | rd << 11
}

fn dmfc0(rt: u32, rd: u32) -> u32 {
    0x4020_0000 | rt << 16 | rd << 11
}

// The guest itself writes the vector into RAM via the direct kernel alias.
fn vector(p: &mut Vec<u32>, offset: u32, handler: &[u32]) {
    li(p, 26, 0x8000_0000 + offset);
    for (i, &word) in handler.iter().enumerate() {
        li(p, 27, word);
        p.push(0xaf5b_0000 | (i as u32 * 4)); // sw k1,4*i(k0)
    }
}

fn install(p: &mut Vec<u32>, index: u32, hi: u32, even: u32, odd: u32, mask: u32) {
    for (rd, value) in [(0, index), (10, hi), (2, even), (3, odd), (5, mask)] {
        set(p, rd, value);
    }
    p.push(TLBWI);
}

#[test]
fn even_and_odd_pages_share_physical_aliases_and_reservations() {
    let mut p = vec![];
    install(&mut p, 2, VA, (0x2000 >> 6) | 6, (0x5000 >> 6) | 6, 0);
    li(&mut p, 8, VA);
    li(&mut p, 9, 0xa000_2000);
    li(&mut p, 10, 0x8000_5000);
    li(&mut p, 2, 0x1234_5678);
    p.extend([
        0xad02_0004, // sw r2,4(r8)
        0x8d23_0004, // lw r3,4(r9)
        0xc104_0004, // ll r4,4(r8)
        0x2484_0001, // addiu r4,r4,1
        0xe124_0004, // sc r4,4(r9)
        0x8d05_0004, // lw r5,4(r8)
        0xad45_0008, // sw r5,8(r10)
        0x8d06_1008, // lw r6,0x1008(r8)
    ]);
    assert_eq!(
        &execute(&p)[3..7],
        &[0x1234_5678, 1, 0x1234_5679, 0x1234_5679]
    );
}

#[test]
fn instruction_fetch_keeps_the_virtual_pc_across_a_jump() {
    let mut p = vec![];
    install(&mut p, 0, VA, 2, 0, 0);
    li(&mut p, 8, VA + 0x700);
    p.extend([0x0100_0008, 0x2402_0001]); // jr r8 / addiu r2,zero,1
    let mut rom = program(&p);
    rom[0x1300..0x1304].copy_from_slice(&0x2442_0006u32.to_be_bytes());
    rom[0x1304..0x1308].copy_from_slice(&13u32.to_be_bytes()); // break
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    let stop = machine.run(100).unwrap_err();
    assert_eq!(stop.fault, Fault::Break);
    assert_eq!(stop.pc, VA + 0x704);
    assert_eq!(machine.cpu().registers()[2], 7);
}

#[test]
fn all_seven_page_sizes_select_the_odd_half_and_mask_low_frame_bits() {
    for shift in (12..=24).step_by(2) {
        let size = 1 << shift;
        let mask = (size - 0x1000) << 1;
        let base = 0x0200_0000;
        let mut p = vec![];
        install(&mut p, 5, base, 0, ((size - 0x1000) >> 6) | 6, mask);
        li(&mut p, 8, base + size + 0x800);
        li(&mut p, 9, 0x8000_0800);
        p.extend([0xad08_0000, 0x8d22_0000]); // sw r8,0(r8) / lw r2,0(r9)
        assert_eq!(execute(&p)[2], u64::from(base + size + 0x800));
    }
}

#[test]
fn probe_checks_asid_even_on_invalid_pages_and_readback_normalizes_global() {
    let mut p = vec![];
    install(&mut p, 5, VA | 0x602a, 7, 0, 0x6000);
    set(&mut p, 10, VA | 0x2b);
    p.extend([TLBP, mfc0(2, 0)]);
    set(&mut p, 10, VA | 0x402a);
    set(&mut p, 5, 0);
    p.extend([
        TLBP,
        mfc0(3, 0),
        TLBR,
        mfc0(4, 10),
        mfc0(5, 2),
        mfc0(6, 3),
        mfc0(7, 5),
    ]);
    let regs = execute(&p);
    assert_eq!(regs[2], 0xffff_ffff_8000_0000);
    assert_eq!(&regs[3..8], &[5, 0x0040_002a, 6, 0, 0x6000]);
}

#[test]
fn global_kernel_mapping_ignores_asid_and_routes_mmio_to_the_same_device() {
    let mut p = vec![];
    let kernel = 0xc040_0000;
    install(&mut p, 7, kernel | 1, (0x0404_0000 >> 6) | 7, 1, 0);
    set(&mut p, 10, kernel | 2);
    p.extend([TLBP, mfc0(2, 0)]);
    li(&mut p, 8, kernel);
    li(&mut p, 9, 0xa404_0000);
    p.extend([0x8d03_001c, 0x8d24_001c]); // SP_SEMAPHORE via TLB and KSEG1
    assert_eq!(&execute(&p)[2..5], &[7, 0, 1]);
}

#[test]
fn switching_asid_and_replacing_a_slot_take_effect_on_the_next_access() {
    let mut p = vec![];
    li(&mut p, 8, VA);
    install(&mut p, 0, VA | 1, (0x2000 >> 6) | 6, 0, 0);
    p.push(0xad08_0000); // sw r8,0(r8)
    install(&mut p, 1, VA | 2, (0x3000 >> 6) | 6, 0, 0);
    p.push(0x8d02_0000); // lw r2,0(r8) sees a different frame
    set(&mut p, 0, 0);
    p.extend([TLBR, 0x8d03_0000]); // restore ASID 1 and load the first frame
    set(&mut p, 2, (0x3000 >> 6) | 6);
    p.extend([TLBWI, 0x8d04_0000]); // remap ASID 1 to the second frame
    set(&mut p, 10, VA | 3);
    p.push(0x8d05_0000);
    let rom = program(&p);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    assert_eq!(machine.run(100).unwrap_err().fault, Fault::TlbMiss(VA));
    assert_eq!(&machine.cpu().registers()[2..5], &[0, u64::from(VA), 0]);
}

#[test]
fn wired_resets_random_and_protects_low_slots_from_tlbwr() {
    let mut p = vec![];
    install(&mut p, 0, VA, 6, 6, 0);
    set(&mut p, 10, VA + 0x2000);
    set(&mut p, 6, 30);
    p.extend([mfc0(2, 1), mfc0(3, 1), TLBWR, TLBP, mfc0(4, 0)]);
    set(&mut p, 10, VA);
    p.extend([TLBP, mfc0(5, 0), mfc0(6, 6)]);
    assert_eq!(&execute(&p)[2..7], &[31, 30, 31, 0, 30]);
}

#[test]
fn translation_faults_preserve_the_address_and_delay_slot_without_storing() {
    let mut ram = vec![0; RAM_SIZE];
    for (ins, fault) in [
        (0x8d02_1000, Fault::TlbInvalid(VA + 0x1000)), // lw odd
        (0x8d02_2000, Fault::TlbMiss(VA + 0x2000)),    // lw out of pair
        (0xad02_0000, Fault::TlbModified(VA)),         // sw
        (0xa902_0003, Fault::TlbModified(VA + 3)),     // swl
        (0xb502_0007, Fault::TlbModified(VA + 7)),     // sdr
        (0xe102_0000, Fault::TlbModified(VA)),         // sc without reservation
        (0xe502_0000, Fault::TlbModified(VA)),         // swc1
    ] {
        let mut p = vec![];
        install(&mut p, 0, VA, (0x2000 >> 6) | 2, 0, 0);
        li(&mut p, 8, VA);
        li(&mut p, 2, 0x1234_5678);
        p.extend([0x8d03_0000, 0x1000_0001, ins]); // load clean page, branch, slot
        let rom = program(&p);
        let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        let stop = Stop {
            pc: ENTRY + (p.len() as u32 - 1) * 4,
            delay_slot: true,
            fault,
        };
        assert_eq!(machine.run(100), Err(stop));
        assert_eq!(machine.run(1), Err(stop));
        assert_eq!(&machine.ram()[0x2000..0x2008], &[0; 8]);
        assert_eq!(machine.cpu().registers()[2], 0x1234_5678);
    }
}

#[test]
fn error_level_bypasses_user_translation_until_status_is_restored() {
    let mut p = vec![];
    install(&mut p, 0, 0, 0, 0, 0);
    set(&mut p, 12, 4);
    p.push(0x8c02_0318); // lw r2,0x318(zero)
    set(&mut p, 12, 0);
    p.push(0x8c03_0318);
    let rom = program(&p);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    assert_eq!(
        machine.run(100).unwrap_err().fault,
        Fault::TlbInvalid(0x318)
    );
    assert_eq!(machine.cpu().registers()[2], RAM_SIZE as u64);
}

#[test]
fn unsupported_page_mask_stops_at_the_write_instruction() {
    let mut p = vec![];
    install(&mut p, 0, VA, 6, 6, 0x2000);
    let rom = program(&p);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    let stop = machine.run(100).unwrap_err();
    assert_eq!(stop.pc, ENTRY + (p.len() as u32 - 1) * 4);
    assert_eq!(stop.fault, Fault::BadPageMask(0x2000));
}

#[test]
fn first_fetch_miss_refills_an_empty_tlb_then_retries_the_virtual_pc() {
    let mut p = vec![];
    let handler = [
        mfc0(2, 13),
        mfc0(3, 14),
        mfc0(4, 8),
        mfc0(5, 4),
        mfc0(6, 10),
        mfc0(7, 12),
        TLBWI,
        ERET,
    ];
    vector(&mut p, 0, &handler);
    set(&mut p, 2, 2); // map the even page to frame 0 on TLBWI
    set(&mut p, 4, 0x9080_ffff);
    set(&mut p, 10, 0x2a);
    li(&mut p, 8, VA + 0x700);
    p.extend([0x0100_0008, 0]); // jr r8 / nop
    let mut rom = program(&p);
    rom[0x1300..0x1304].copy_from_slice(&mfc0(9, 12).to_be_bytes());
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(p.len() as u32 + 1).unwrap();
    assert_eq!(m.cpu().pc(), 0x8000_0000);
    assert_eq!(m.cpu().retired(), p.len() as u64);
    m.run(handler.len() as u32).unwrap();
    assert_eq!(m.cpu().pc(), VA + 0x700);
    m.run(1).unwrap();
    let r = m.cpu().registers();
    assert_eq!(&r[2..5], &[8, 0x0040_0700, 0x0040_0700]); // TLBL, EPC, BadVAddr
    assert_eq!(r[5] as u32, 0x9080_2000); // PTEBase | BadVPN2
    assert_eq!(r[6], 0x0040_002a); // faulting VPN2 with original ASID
    assert_eq!((r[7], r[9]), (0x3400_0002, 0x3400_0000)); // EXL until ERET
}

#[test]
fn a_store_miss_in_a_delay_slot_restarts_at_the_branch() {
    let mut p = vec![];
    let handler = [mfc0(2, 13), mfc0(3, 14), mfc0(4, 8), TLBWR, ERET];
    vector(&mut p, 0, &handler);
    set(&mut p, 2, (0x2000 >> 6) | 6);
    set(&mut p, 13, 0x300); // pending software interrupts
    li(&mut p, 8, VA);
    let branch = ENTRY + p.len() as u32 * 4;
    p.extend([0x1000_0002, 0xad08_0234, 13, 0x8d09_0234]); // branch / sw / break / lw
    let rom = program(&p);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(p.len() as u32 - 2).unwrap();
    assert_eq!(m.cpu().pc(), 0x8000_0000);
    assert!(!m.cpu().in_delay_slot());
    assert_eq!(&m.ram()[0x2234..0x2238], &[0; 4]);
    m.run(handler.len() as u32).unwrap();
    assert_eq!(m.cpu().pc(), branch);
    m.run(3).unwrap();
    let r = m.cpu().registers();
    assert_eq!(r[2] as u32, 0x8000_030c); // BD, both IP bits, TLBS
    assert_eq!(r[3] as u32, branch);
    assert_eq!(r[4] as u32, VA + 0x234);
    assert_eq!(r[9] as u32, VA);
}

#[test]
fn invalid_and_clean_pages_use_the_general_vector_and_can_be_repaired() {
    let mut ram = vec![0; RAM_SIZE];
    for (flags, ins, cause) in [
        (0, 0x8d09_0000, 8),  // invalid load
        (0, 0xad08_0000, 12), // invalid store
        (2, 0xad08_0000, 4),  // modification
    ] {
        let mut p = vec![];
        let mut handler = vec![mfc0(2, 13), mfc0(3, 8), TLBP, mfc0(4, 0), TLBR];
        set(&mut handler, 2, (0x2000 >> 6) | 6);
        handler.extend([TLBWI, ERET]);
        vector(&mut p, 0x180, &handler);
        install(&mut p, 7, VA | 1, (0x2000 >> 6) | flags, 0, 0);
        set(&mut p, 10, 1); // the fault must restore EntryHi.VPN2 for TLBP
        li(&mut p, 8, VA);
        p.push(ins);
        let rom = program(&p);
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(p.len() as u32).unwrap();
        assert_eq!(m.cpu().pc(), 0x8000_0180);
        m.run(handler.len() as u32 + 1).unwrap();
        assert_eq!(m.cpu().pc(), ENTRY + p.len() as u32 * 4);
        assert_eq!(&m.cpu().registers()[2..5], &[cause, u64::from(VA), 7]);
        let expected = if cause == 8 { 0 } else { VA };
        assert_eq!(&m.ram()[0x2000..0x2004], &expected.to_be_bytes());
    }
}

#[test]
fn nested_miss_updates_bad_address_and_context_but_preserves_outer_epc_and_bd() {
    let mut p = vec![];
    vector(&mut p, 0, &[0x8d22_0004]); // lw r2,4(r9) also misses
    let general = [
        mfc0(2, 13),
        mfc0(3, 14),
        dmfc0(4, 8),
        dmfc0(5, 10),
        dmfc0(6, 20),
        mfc0(7, 4),
    ];
    vector(&mut p, 0x180, &general);
    set(&mut p, 10, 0x2a);
    li(&mut p, 8, VA);
    li(&mut p, 9, 0xc040_8000);
    let branch = ENTRY + p.len() as u32 * 4;
    p.extend([0x1000_0001, 0xad08_0000]); // branch / sw r8,0(r8)
    let rom = program(&p);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(p.len() as u32 + 1).unwrap();
    assert_eq!(m.cpu().pc(), 0x8000_0180);
    assert_eq!(m.cpu().retired(), p.len() as u64 - 1);
    m.run(general.len() as u32).unwrap();
    let r = m.cpu().registers();
    assert_eq!(r[2] as u32, 0x8000_0008); // outer BD, inner TLBL
    assert_eq!(r[3] as u32, branch);
    assert_eq!(r[4], 0xffff_ffff_c040_8004);
    assert_eq!(r[5], 0xc000_00ff_c040_802a);
    assert_eq!(r[6], 0x1_ffe0_2040);
    assert_eq!(r[7], 0x0060_2040);
}

#[test]
fn bev_selects_bootstrap_vectors_without_assuming_a_pif_rom_is_present() {
    let mut ram = vec![0; RAM_SIZE];
    for (status, vector) in [(0x0040_0000, 0xbfc0_0200), (0x0040_0002, 0xbfc0_0380)] {
        let mut p = vec![];
        set(&mut p, 12, status);
        p.push(0x8c02_0000); // lw r2,0(zero)
        let rom = program(&p);
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(p.len() as u32).unwrap();
        assert_eq!(m.cpu().pc(), vector);
        assert_eq!(m.run(1).unwrap_err().fault, Fault::Unmapped(vector));
    }
}
