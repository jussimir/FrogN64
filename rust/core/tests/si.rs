// Exercise SI through the public machine using guest stores and loads only.
use frogn64_core::{Fault, Machine, RAM_SIZE};

const BUFFER: usize = 0x800;
const PACKET: usize = 0x1000 + BUFFER - 0x400;
const SETUP: [u32; 5] = [
    0x3c08_a480, // t0 = SI
    0x3409_0800, // t1 = RDRAM buffer
    0x3c0a_1fc0, // t2 = PIF RAM
    0x354a_07c0,
    0x3c0b_a430, // t3 = MI
];
const WRITE: [u32; 2] = [0xad09_0000, 0xad0a_0010];
const READ: [u32; 2] = [0xad09_0000, 0xad0a_0004];
const ACK: u32 = 0xad00_0018;
const POLL: [u8; 9] = [0xff, 1, 4, 1, 0, 0, 0, 0, 0xfe];

fn image(code: &[u32], packet: &[u8]) -> Vec<u8> {
    let mut rom = vec![0; PACKET + 64];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[8..12].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    let (words, _) = rom[0x1000..PACKET].as_chunks_mut::<4>();
    for (index, instruction) in SETUP.iter().chain(code).enumerate() {
        words[index] = instruction.to_be_bytes();
    }
    rom[PACKET..PACKET + packet.len()].copy_from_slice(packet);
    rom[PACKET + 63] = 1;
    rom
}

fn exchange(packet: &[u8]) -> [u8; 64] {
    let rom = image(&[WRITE, READ].concat(), packet);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(&rom[..], &mut ram).unwrap();
    machine.run((SETUP.len() + 4) as u32).unwrap();
    machine.ram()[BUFFER..BUFFER + 64].try_into().unwrap()
}

#[test]
fn read_samples_each_dma_and_preserves_signed_axes() {
    let rom = image(&[WRITE, READ, READ].concat(), &POLL);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(&rom[..], &mut ram).unwrap();
    machine.run((SETUP.len() + 2) as u32).unwrap();
    machine.set_controller(0x8030, -80, 68);
    machine.run(2).unwrap();
    assert_eq!(
        &machine.ram()[BUFFER..BUFFER + 9],
        &[0xff, 1, 4, 1, 0x80, 0x30, 176, 68, 0xfe]
    );
    assert_eq!(machine.ram()[BUFFER + 63], 0);
    machine.set_controller(0x0101, 0, -1);
    machine.run(2).unwrap();
    assert_eq!(&machine.ram()[BUFFER + 4..BUFFER + 8], &[1, 1, 0, 255]);
}

#[test]
fn identify_and_reset_report_standard_pad_no_accessory() {
    for command in [0x00, 0xff] {
        let result = exchange(&[1, 3, command, 0, 0, 0, 0xfe]);
        assert_eq!(&result[..7], &[1, 3, command, 5, 0, 0, 0xfe]);
    }
}

#[test]
fn absence_skip_and_terminator_preserve_other_bytes() {
    for skip in [0, 0xfd] {
        let result = exchange(&[skip, 1, 4, 1, 2, 3, 4, 5, 0xfe, 1, 3, 0]);
        assert_eq!(
            &result[..12],
            &[skip, 1, 0x84, 1, 2, 3, 4, 5, 0xfe, 1, 3, 0]
        );
    }
    let result = exchange(&[1, 3, 0, 0, 0, 0, 0xff, 1, 3, 0, 0, 0, 0, 0xfe]);
    assert_eq!(&result[3..9], &[5, 0, 0, 0xff, 1, 0x83]);
    assert_eq!(exchange(&[1, 3, 0x75, 0, 0, 0, 0xfe])[1], 0x83);
}

#[test]
fn malformed_lengths_never_touch_control_or_following_packet() {
    let result = exchange(&[1, 2, 1, 42, 42, 1, 3, 0, 0, 0, 0, 0xfe]);
    assert_eq!(&result[..8], &[1, 0x42, 1, 42, 42, 1, 0x83, 0]);
    let mut packet = [0xff; 63];
    packet[60..].copy_from_slice(&[1, 4, 1]);
    assert_eq!(&exchange(&packet)[60..], &[1, 0x44, 1, 0]);
    packet[60..].copy_from_slice(&[0xff, 0xff, 1]);
    assert_eq!(&exchange(&packet)[60..], &[0xff, 0xff, 1, 0]);
}

#[test]
fn both_transfers_raise_si_and_mi_and_status_write_acknowledges() {
    let mut code = Vec::new();
    for dma in [WRITE, READ] {
        code.extend(dma);
        code.extend([
            0x8d0c_0018, // lw t4, SI_STATUS
            0x8d6d_0008, // lw t5, MI_INTR
            ACK,
            0x8d0e_0018, // lw t6, SI_STATUS
            0x8d6f_0008, // lw t7, MI_INTR
        ]);
    }
    let rom = image(&code, &POLL);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(&rom[..], &mut ram).unwrap();
    machine.run(SETUP.len() as u32).unwrap();
    for _ in 0..2 {
        machine.run(7).unwrap();
        assert_eq!(&machine.cpu().registers()[12..16], &[0x1000, 2, 0, 0]);
    }
}

#[test]
fn invalid_dma_addresses_fail_before_mutating_memory() {
    for trigger in [WRITE[1], READ[1]] {
        let rom = image(
            &[
                0x3c09_003f,
                0x3529_fff8, // t1 = 4 MiB - 8
                0xad09_0000,
                trigger,
            ],
            &POLL,
        );
        let mut ram = vec![0; RAM_SIZE];
        let mut machine = Machine::boot(&rom[..], &mut ram).unwrap();
        let err = machine.run(10).unwrap_err();
        assert_eq!(err.fault, Fault::Unmapped(0x003f_fff8));
        assert_eq!(&machine.ram()[RAM_SIZE - 8..], &[0; 8]);
    }
    let rom = image(&[0xad09_0000, 0xad00_0004], &POLL);
    let mut ram = vec![0; RAM_SIZE];
    let mut machine = Machine::boot(&rom[..], &mut ram).unwrap();
    assert_eq!(machine.run(10).unwrap_err().fault, Fault::Unmapped(0));
    assert_eq!(&machine.ram()[BUFFER..BUFFER + 9], &POLL);
}
