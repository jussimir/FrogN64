//! Synthetic MIPS programs submit OSTasks via SP DMA and raw commands via DPC.
use frogn64_core::{Fault, Machine, RAM_SIZE, RspStats, Stop};

const ENTRY: u32 = 0x8000_0400;
const TASK: u32 = 0x1000;
const UCODE: u32 = 0x1100;
const LIST: u32 = 0x1400;
const SYNC: u32 = 0xe900_0000;
const END: u32 = 0xdf00_0000;

// r1..r3 hold the SP, DPC and MI register bases. r4 is scratch.
const SP: u32 = 1;
const DP: u32 = 2;
const MI: u32 = 3;

fn setup() -> Vec<u32> {
    vec![0x3c01_a404, 0x3c02_a410, 0x3c03_a430]
}

fn write(p: &mut Vec<u32>, base: u32, offset: u32, value: u32) {
    p.extend([
        0x3c04_0000 | (value >> 16),
        0x3484_0000 | (value & 0xffff),
        0xac04_0000 | (base << 21) | offset,
    ]);
}

fn read(base: u32, offset: u32, dst: u32) -> u32 {
    0x8c00_0000 | (base << 21) | (dst << 16) | offset
}

fn dma(p: &mut Vec<u32>, dmem: u32, dram: u32, size: u32) {
    write(p, SP, 0, dmem);
    write(p, SP, 4, dram);
    write(p, SP, 8, size - 1);
}

fn task() -> Vec<u32> {
    let mut p = setup();
    dma(&mut p, 0xfc0, TASK, 64);
    write(&mut p, MI, 12, 0x802); // unmask SP and DP on IP2
    p
}

fn word(rom: &mut [u8], physical: u32, value: u32) {
    let i = 0x1000 + physical as usize - 0x400;
    rom[i..i + 4].copy_from_slice(&value.to_be_bytes());
}

fn image(program: &[u32], words: &[u32]) -> Vec<u8> {
    let mut rom = vec![0; 0x2200];
    rom[..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    for (base, data) in [(0x400, program), (LIST, words)] {
        for (i, &value) in data.iter().enumerate() {
            word(&mut rom, base + 4 * i as u32, value);
        }
    }
    // Exercise both CPU aliases for guest pointers inside OSTask.
    for (field, value) in [
        (0, 1),
        (3, 0x80),
        (6, 0x8000_0000 | UCODE),
        (7, 8),
        (12, 0xa000_0000 | LIST),
        (13, words.len() as u32 * 4),
    ] {
        word(&mut rom, TASK + 4 * field, value);
    }
    word(&mut rom, UCODE, u32::from_be_bytes(*b"F3DE"));
    word(&mut rom, UCODE + 4, u32::from_be_bytes(*b"X2  "));
    rom
}

#[test]
fn break_and_full_sync_raise_independent_interrupts_and_acknowledge_in_either_order() {
    let mut ram = vec![0; RAM_SIZE];
    for (intr_break, full_sync, dp_first) in [
        (false, false, false),
        (false, true, true),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let mut p = task();
        write(&mut p, SP, 16, 0x100); // SET_INTR_BREAK
        write(&mut p, SP, 16, if intr_break { 1 } else { 0x81 });
        p.extend([read(SP, 16, 8), read(MI, 8, 9), 0x400a_6800]); // status, MI_INTR, Cause
        let ack = |p: &mut Vec<u32>, dp| {
            if dp {
                write(p, MI, 0, 0x800);
            } else {
                write(p, SP, 16, 8);
            }
        };
        ack(&mut p, dp_first);
        p.extend([read(MI, 8, 11), 0x400c_6800]);
        ack(&mut p, !dp_first);
        p.extend([read(MI, 8, 13), 0x400e_6800, read(SP, 16, 15)]);
        let rom = image(&p, &[if full_sync { SYNC } else { 0xe700_0000 }, 0, END, 0]);
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(p.len() as u32).unwrap();
        let r = m.cpu().registers();
        let status = if intr_break { 0x243 } else { 0x203 }; // HALT, BROKE, SIG2
        let pending = u64::from(intr_break) | (u64::from(full_sync) << 5);
        let left = pending & if dp_first { 1 } else { 32 };
        assert_eq!(&r[8..10], &[status, pending]);
        assert_eq!(r[10] & 0x400, u64::from(pending != 0) << 10);
        assert_eq!(r[11], left);
        assert_eq!(r[12] & 0x400, u64::from(left != 0) << 10);
        assert_eq!(&r[13..16], &[0, 0, status]);
        assert_eq!(m.rsp_stats().graphics_tasks, 1);
        assert_eq!(m.rsp_stats().dp_syncs, u32::from(full_sync));
    }
}

#[test]
fn freeze_defers_graphics_until_clear_and_halt_cancels_a_pending_launch() {
    for cancel in [false, true] {
        let mut p = task();
        write(&mut p, DP, 12, 8); // SET_FREEZE
        write(&mut p, SP, 16, 0x101); // CLR_HALT, SET_INTR_BREAK
        p.extend([read(SP, 16, 8), read(DP, 12, 9), read(MI, 8, 10)]);
        let paused = p.len() as u32;
        if cancel {
            write(&mut p, SP, 16, 2);
        }
        write(&mut p, DP, 12, 4); // CLR_FREEZE
        write(&mut p, DP, 12, 4); // idempotent
        p.extend([read(SP, 16, 11), read(DP, 12, 12), read(MI, 8, 13)]);
        let rom = image(&p, &[SYNC, 0, END, 0]);
        let mut ram = vec![0; RAM_SIZE];
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(paused).unwrap();
        assert_eq!(m.rsp_task_header(), (1, 16));
        assert_eq!(m.rsp_stats(), RspStats::default());
        assert_eq!(&m.cpu().registers()[8..11], &[0x40, 0x82, 0]);
        m.run(p.len() as u32 - paused).unwrap();
        let expected = if cancel {
            [0x41, 0x80, 0]
        } else {
            [0x243, 0x80, 33]
        };
        assert_eq!(&m.cpu().registers()[11..14], &expected);
        assert_eq!(m.rsp_stats().graphics_tasks, u32::from(!cancel));
        assert_eq!(m.rsp_stats().dp_syncs, u32::from(!cancel));
    }
}

#[test]
fn freeze_does_not_block_an_audio_task_or_invent_a_dp_interrupt() {
    let mut p = task();
    write(&mut p, DP, 12, 8);
    write(&mut p, SP, 16, 0x101);
    p.extend([read(SP, 16, 8), read(DP, 12, 9), read(MI, 8, 10)]);
    let mut rom = image(&p, &[0, 0]); // one audio NOOP
    word(&mut rom, TASK, 2);
    word(&mut rom, TASK + 28, 0x2c0);
    word(&mut rom, UCODE, 1);
    word(&mut rom, UCODE + 0x28, 0x1e24_138c);
    word(&mut rom, UCODE + 0x30, 0xf000_0f00);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(p.len() as u32).unwrap();
    assert_eq!(&m.cpu().registers()[8..11], &[0x243, 0x82, 1]);
    assert_eq!(
        m.rsp_stats(),
        RspStats {
            audio_tasks: 1,
            audio_commands: 1,
            ..Default::default()
        }
    );
}

fn assert_stopped(rom: &[u8], ram: &mut [u8], pc: u32, fault: Fault) {
    let mut m = Machine::boot(rom, ram).unwrap();
    let expected = Stop {
        pc,
        delay_slot: false,
        fault,
    };
    assert_eq!(m.run(200), Err(expected));
    // With IP2 armed, any spurious interrupt would vector on this retry.
    assert_eq!(m.run(1), Err(expected));
    assert_eq!(m.cpu().retired(), u64::from((pc - ENTRY) / 4));
    assert_eq!(m.rsp_stats(), RspStats::default());
}

#[test]
fn bad_task_headers_and_failed_lists_stop_before_notifying_the_cpu() {
    let mut p = task();
    p.extend([0x3404_0401, 0x4084_6000]); // IE and IM2
    write(&mut p, SP, 16, 0x101);
    let pc = ENTRY + 4 * (p.len() as u32 - 1);
    let mut ram = vec![0; RAM_SIZE];
    let list = 0xa000_0000 | LIST;
    let data = 0x8000_0000 | UCODE;
    for (at, value, fault) in [
        (TASK, 0xffff_ffff, Fault::RspStart(0)),
        (TASK + 12, 0, Fault::RspStart(0)),
        (TASK + 12, 4097, Fault::RspStart(0)),
        (TASK + 24, 0xffff_fffc, Fault::RspBounds(0xffff_fffc)),
        (TASK + 28, 3, Fault::RspBounds(data)),
        (TASK + 28, u32::MAX, Fault::RspBounds(data)),
        (TASK + 48, LIST + 4, Fault::RspBounds(LIST + 4)),
        (TASK + 48, 0xffff_fff8, Fault::RspBounds(0xffff_fff8)),
        (
            TASK + 48,
            RAM_SIZE as u32 - 8,
            Fault::RspBounds(RAM_SIZE as u32 - 8),
        ),
        (TASK + 52, 0, Fault::RspBounds(list)),
        (TASK + 52, 9, Fault::RspBounds(list)),
        (TASK + 52, 0xffff_fff8, Fault::RspBounds(list)),
        (UCODE, 0xdead_beef, Fault::RspMicrocode(0xdead_beef)),
        // Even after a full sync, a bad list must not fake task completion.
        (LIST + 8, 0x7f00_0123, Fault::RspCommand(0x7f00_0123)),
    ] {
        let mut rom = image(&p, &[SYNC, 0, END, 0]);
        word(&mut rom, at, value);
        assert_stopped(&rom, &mut ram, pc, fault);
    }
}

#[test]
fn invalid_frozen_task_stays_at_the_release_instruction_on_retry() {
    let mut p = task();
    p.extend([0x3404_0401, 0x4084_6000]); // IE and IM2
    write(&mut p, DP, 12, 8);
    write(&mut p, SP, 16, 0x101);
    write(&mut p, DP, 12, 4);
    let pc = ENTRY + 4 * (p.len() as u32 - 1);
    let rom = image(&p, &[SYNC, 0, 0x7f00_0123, 0]);
    assert_stopped(
        &rom,
        &mut vec![0; RAM_SIZE],
        pc,
        Fault::RspCommand(0x7f00_0123),
    );
}

#[test]
fn raw_dpc_latches_the_first_start_aligns_the_range_and_continues_from_current() {
    let mut p = setup();
    write(&mut p, DP, 12, 8); // freeze
    write(&mut p, DP, 0, LIST + 7);
    write(&mut p, DP, 0, LIST + 8); // ignored while START_VALID
    p.extend([read(DP, 0, 8), read(DP, 12, 9)]);
    write(&mut p, DP, 4, LIST + 23);
    p.extend([read(DP, 4, 10), read(DP, 8, 11), read(MI, 8, 12)]);
    write(&mut p, DP, 12, 4);
    p.extend([read(DP, 8, 13), read(DP, 12, 14), read(MI, 8, 15)]);
    write(&mut p, MI, 0, 0x800);
    p.push(read(MI, 8, 16));
    write(&mut p, DP, 4, LIST + 24);
    p.extend([read(DP, 8, 17), read(MI, 8, 18), read(SP, 16, 19)]);
    let rom = image(&p, &[0x2700_0000, 0, 0x2900_0000, 0, 0x2900_0000, 0]);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(p.len() as u32).unwrap();
    let r = m.cpu().registers();
    let a = u64::from(LIST);
    assert_eq!(&r[8..13], &[a, 0x482, a + 16, a, 0]);
    assert_eq!(&r[13..20], &[a + 16, 0x80, 32, 0, a + 24, 32, 1]);
    assert_eq!(
        m.rsp_stats(),
        RspStats {
            dp_syncs: 2,
            ..Default::default()
        }
    );
}

#[test]
fn raw_xbus_reads_dmem_and_consumes_texture_rectangle_parameters_inline() {
    let mut p = setup();
    dma(&mut p, 0x200, LIST, 64);
    write(&mut p, DP, 12, 2); // SET_XBUS_DMEM_DMA
    write(&mut p, DP, 0, 0x4200);
    write(&mut p, DP, 4, 0x4240);
    p.extend([read(DP, 8, 8), read(DP, 12, 9), read(MI, 8, 10)]);
    let mut rom = image(
        &p,
        &[
            0x3f10_0001,
            0x3000, // SetColorImage
            0x2f20_0000,
            0, // copy cycle
            0x3d10_0001,
            0x1500, // SetTextureImage
            0x3510_0200,
            0, // SetTile
            0x3400_0000,
            0x4000, // LoadTile
            0x2400_4000,
            0, // 2 x 1 texture rectangle
            0x0000_0000,
            0x1000_0400, // raw S,T and slopes, no GBI wrappers
            0x2900_0000,
            0, // full sync
        ],
    );
    word(&mut rom, 0x1500, 0xf801_07c1);
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    m.run(p.len() as u32).unwrap();
    assert_eq!(&m.cpu().registers()[8..11], &[0x4240, 0x81, 32]);
    assert_eq!(&m.ram()[0x3000..0x3004], &[0xf8, 1, 7, 0xc1]);
    assert_eq!(m.rsp_stats().dp_syncs, 1);
}

#[test]
fn raw_dpc_checks_installed_ram_and_does_not_fetch_a_truncated_rectangle() {
    let mut ram = vec![0; RAM_SIZE];
    for start in [LIST, RAM_SIZE as u32, 0xff_fff0] {
        let mut p = setup();
        write(&mut p, MI, 12, 0x802);
        p.extend([0x3404_0401, 0x4084_6000]); // IE and IM2
        write(&mut p, DP, 0, start);
        write(&mut p, DP, 4, start + 8);
        let rom = image(&p, &[0x2400_0000, 0, SYNC, 0]);
        assert_stopped(
            &rom,
            &mut ram,
            ENTRY + 4 * (p.len() as u32 - 1),
            Fault::RspBounds(start),
        );
    }
}

#[test]
fn shaded_edges_reach_the_same_pixels_via_raw_dpc_and_fast3d_halves() {
    // Four rows, left major edge at x=0, minor edge from (4,0) to (0,4).
    // Constant opaque red and zero derivatives. No microcode data from a ROM.
    let mut packet = [0u32; 24];
    packet[..8].copy_from_slice(&[0xcc80_0010, 16 << 16, 0, 0, 0, 0, 4 << 16, 0xffff_0000]);
    packet[8] = 255 << 16;
    packet[9] = 255;
    let mut reference = None;
    for raw in [true, false] {
        let mut words = vec![0xff10_0003, 0x3000];
        let mut p = if raw { setup() } else { task() };
        if raw {
            words.extend(packet);
            words.extend([SYNC, 0]);
            write(&mut p, DP, 0, LIST);
            write(&mut p, DP, 4, LIST + words.len() as u32 * 4);
        } else {
            for (i, value) in packet.into_iter().enumerate() {
                let cmd = if i == 23 {
                    0xb3
                } else if i % 2 == 0 {
                    0xb4
                } else {
                    0xb2
                };
                words.extend([cmd << 24, value]);
            }
            words.extend([SYNC, 0, 0xb800_0000, 0]);
            write(&mut p, SP, 16, 1);
        }
        let mut rom = image(&p, &words);
        if !raw {
            word(&mut rom, UCODE, u32::from_be_bytes(*b"Fast"));
            word(&mut rom, UCODE + 4, u32::from_be_bytes(*b"3D  "));
        }
        let mut ram = vec![0; RAM_SIZE];
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(p.len() as u32).unwrap();
        assert_eq!((m.rsp_stats().triangles, m.rsp_stats().dp_syncs), (1, 1));
        let pixels = &m.ram()[0x3000..0x3020];
        assert_eq!(&pixels[..2], &[0xf8, 1]);
        assert_eq!(&pixels[30..], &[0, 0]);
        assert_eq!(
            pixels,
            reference.get_or_insert_with(|| pixels.to_vec()).as_slice()
        );
        if !raw {
            // An early HALF_2 is invalid. Do not swallow the following commands.
            word(&mut rom, LIST + 16, 0xb300_0000);
            assert_stopped(
                &rom,
                &mut ram,
                ENTRY + (p.len() as u32 - 1) * 4,
                Fault::RspCommand(0xb300_0000),
            );
        }
    }
}
