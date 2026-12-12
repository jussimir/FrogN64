//! Synthetic cartridge with an independent IPL3 and a flat KSEG1 payload.
use frogn64_core::{BootMode, Cic, EXPANDED_RAM_SIZE, Fault, Machine, RAM_SIZE, Source};

const IPL3: [u32; 14] = [
    0x3c01_a470, // RI_BASE
    0x8c25_000c, // lw r5,RI_SELECT
    0x3c01_a460, // PI_BASE
    0x3402_0800, // target physical 0x800
    0xac22_0000, // PI_DRAM_ADDR
    0x3c03_1000,
    0x3463_1000, // ROM payload at 0x10001000
    0xac23_0004, // PI_CART_ADDR
    0x3404_000f,
    0xac24_000c, // PI_WR_LEN triggers DMA of 16 bytes
    0x3c06_a000,
    0x34c6_0800, // cached/uncached alias test
    0x00c0_0008, // jr r6
    0x3407_f064, // delay slot marker
];
const PAYLOAD: [u32; 4] = [
    0x3c01_a400,
    0xac20_0040, // overwrite IPL3 in DMEM
    0x3408_1234,
    0x0000_000d, // break
];

fn image() -> Vec<u8> {
    let mut rom = vec![0; 0x1010];
    rom[..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    // A valid IPL3 may ignore the header's entry. Direct boot must reject it.
    rom[8..12].copy_from_slice(&0xdead_beefu32.to_be_bytes());
    for (start, code) in [(0x40, &IPL3[..]), (0x1000, &PAYLOAD[..])] {
        for (ins, dst) in code.iter().zip(rom[start..].as_chunks_mut::<4>().0) {
            dst.copy_from_slice(&ins.to_be_bytes());
        }
    }
    rom
}

#[test]
fn dmem_boot_runs_guest_pi_transfer_and_uncached_payload() {
    let mut ram = vec![0xaa; EXPANDED_RAM_SIZE];
    let mut fingerprint = None;
    for (country, tv, width) in [(b'E', 1, 1), (b'P', 0, 2), (b'B', 2, 4)] {
        let mut rom = image();
        rom[0x3e] = country;
        for word in rom.chunks_exact_mut(width) {
            word.reverse();
        }
        assert_eq!(
            Machine::boot(rom.as_slice(), &mut ram).err(),
            Some(Fault::BadEntry(0xdead_beef))
        );
        let mut m = Machine::boot_with_mode(rom.as_slice(), &mut ram, BootMode::Ipl3).unwrap();
        assert_eq!(m.boot_mode(), BootMode::Ipl3);
        assert_eq!(m.cpu().pc(), 0xa400_0040);
        assert_eq!(m.cpu().registers()[19..24], [0, tv, 0, 0x3f, 0]);
        assert_eq!(m.cpu().registers()[29], 0xffff_ffff_a400_1ff0);
        assert_eq!(m.cic(), Cic::Unknown);
        assert_eq!(
            &m.ram()[0x318..0x31c],
            &(EXPANDED_RAM_SIZE as u32).to_be_bytes()
        );
        assert_eq!(&m.ram()[0x300..0x310], &[0; 16]);
        let crc = *fingerprint.get_or_insert_with(|| m.ipl3_crc32());

        m.run(9).unwrap();
        assert_eq!(m.cpu().registers()[5], 0x14);
        assert_eq!(&m.ram()[0x800..0x810], &[0; 16]);
        m.run(1).unwrap();
        assert_eq!(&m.ram()[0x800..0x810], &image()[0x1000..]);
        m.run(4).unwrap();
        assert_eq!(m.cpu().pc(), 0xa000_0800);
        assert_eq!(m.cpu().registers()[7], 0xf064);
        let stop = m.run(4).unwrap_err();
        assert_eq!(stop.pc, 0xa000_080c);
        assert_eq!(stop.fault, Fault::Break);
        assert_eq!(m.cpu().registers()[8], 0x1234);
        assert_eq!(m.ipl3_crc32(), crc);
    }
}

#[test]
fn empty_ipl3_requires_direct_mode_and_does_not_dirty_ram() {
    let mut ram = vec![0xab; RAM_SIZE];
    for fill in [0x00, 0xff] {
        let mut rom = image();
        rom[8..12].copy_from_slice(&0xa000_0800u32.to_be_bytes());
        rom[0x40..0x1000].fill(fill);
        ram.fill(0xab);
        assert_eq!(
            Machine::boot_with_mode(rom.as_slice(), &mut ram, BootMode::Ipl3).err(),
            Some(Fault::MissingIpl3)
        );
        assert!(ram.iter().all(|&v| v == 0xab));
        let m = Machine::boot_with_mode(rom.as_slice(), &mut ram, BootMode::Direct).unwrap();
        assert_eq!(m.boot_mode(), BootMode::Direct);
        assert_eq!(m.cpu().pc(), 0xa000_0800);
        assert_eq!(&m.ram()[0x800..0x810], &rom[0x1000..]);
    }
}

#[test]
fn ipl3_payload_io_only_occurs_when_requested_by_guest() {
    struct MissingPayload(Vec<u8>);
    impl Source for MissingPayload {
        fn size(&self) -> u32 {
            self.0.len() as u32
        }

        fn read_at(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), Fault> {
            if offset as usize + dst.len() > 0x1000 {
                return Err(Fault::Io);
            }
            self.0.as_slice().read_at(offset, dst)
        }
    }

    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot_with_mode(MissingPayload(image()), &mut ram, BootMode::Ipl3).unwrap();
    m.run(9).unwrap();
    let stop = m.run(1).unwrap_err();
    assert_eq!(stop.pc, 0xa400_0064);
    assert_eq!(stop.fault, Fault::Io);
    assert_eq!(&m.ram()[0x800..0x810], &[0; 16]);
}
