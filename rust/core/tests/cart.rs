//! Direct boot and cartridge transfers driven by guest code, including swapped files.
use frogn64_core::{EXPANDED_RAM_SIZE, Fault, Format, Machine, RAM_SIZE, Source};

const ENTRY: u32 = 0x8000_0400;
const TITLE: &[u8; 20] = b"FROG TEST CARTRIDGE!";
const FORMATS: [Format; 3] = [Format::Z64, Format::V64, Format::N64];

fn image(words: &[u32], format: Format) -> Vec<u8> {
    let mut rom = vec![0; 0x1100];
    rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[8..12].copy_from_slice(&ENTRY.to_be_bytes());
    rom[32..52].copy_from_slice(TITLE);
    rom[0x3e] = b'P';
    for (chunk, ins) in rom[0x1000..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
        chunk.copy_from_slice(&ins.to_be_bytes());
    }
    for word in rom.as_chunks_mut::<4>().0 {
        match format {
            Format::Z64 => (),
            Format::V64 => {
                word.swap(0, 1);
                word.swap(2, 3);
            }
            Format::N64 => word.reverse(),
        }
    }
    rom
}

#[test]
fn header_boot_code_dmem_and_subword_reads_agree_in_all_formats() {
    let mut ram = vec![0; RAM_SIZE];
    for format in FORMATS {
        let rom = image(
            &[
                0x3c01_b000, // cartridge base
                0x9022_0021, // lbu r2,0x21(r1)
                0x9423_0022, // lhu r3,0x22(r1)
                0x8c24_0020, // lw r4,0x20(r1)
                0x3c01_a400, // SP DMEM base
                0x8c25_0020, // lw r5,0x20(r1)
                0xac20_0020, // overwrite this copy only
                0x3c01_b000,
                0xac20_0020, // store to cartridge should fail
            ],
            format,
        );
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        assert_eq!(m.header().format, format);
        assert_eq!(m.header().name, *TITLE);
        assert_eq!(m.header().entry, ENTRY);
        assert_eq!(m.header().country, b'P');
        assert_eq!(m.run(9).unwrap_err().fault, Fault::ReadOnly(0xb000_0020));
        let r = m.cpu().registers();
        assert_eq!(r[2], u64::from(b'R'));
        assert_eq!(r[3], u16::from_be_bytes(*b"OG") as u64);
        assert_eq!(r[4], u32::from_be_bytes(*b"FROG") as u64);
        assert_eq!(r[5], r[4]);
    }
}

#[test]
fn disk_presence_probe_uses_the_physical_address_only() {
    let rom = image(
        &[
            0x3c01_a500,
            0x8c22_0508, // uncached DD status
            0x3c01_8500,
            0x8c23_0508, // same register through KSEG0
            0x8c24_050c, // unimplemented neighbor must still fault
        ],
        Format::Z64,
    );
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
    assert_eq!(m.run(5).unwrap_err().fault, Fault::Unmapped(0x8500_050c));
    assert_eq!(&m.cpu().registers()[2..4], &[u64::MAX; 2]);
    assert_eq!(m.vi_fields(), 0);
}

#[test]
fn direct_boot_initializes_guest_memory_tv_and_uncached_entry() {
    let mut ram = vec![0xaa; EXPANDED_RAM_SIZE];
    for (country, tv) in [(b'E', 1u32), (b'P', 0), (b'B', 2)] {
        let mut rom = image(&[0x2401_0042], Format::Z64);
        rom[0x3e] = country;
        rom[8..12].copy_from_slice(&0xa000_1000u32.to_be_bytes());
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        assert_eq!(m.cpu().pc(), 0xa000_1000);
        assert_eq!(m.cpu().registers()[20], tv as u64);
        assert_eq!(&m.ram()[0x300..0x304], &tv.to_be_bytes());
        assert_eq!(
            &m.ram()[0x318..0x31c],
            &(EXPANDED_RAM_SIZE as u32).to_be_bytes()
        );
        assert_eq!(m.ram()[EXPANDED_RAM_SIZE - 1], 0);
        m.run(1).unwrap();
        assert_eq!(m.cpu().registers()[1], 0x42);
    }
}

#[test]
fn bad_images_and_ram_sizes_fail_before_modifying_ram() {
    let mut ram = vec![0xaa; RAM_SIZE];
    let mut rom = image(&[], Format::Z64);
    assert_eq!(
        Machine::boot(rom.as_slice(), &mut ram[..512]).err(),
        Some(Fault::BadRamSize)
    );
    for size in [0, 63, 0x1000, 0x1005] {
        assert_eq!(
            Machine::boot(&rom[..size], &mut ram).err(),
            Some(Fault::ShortRom)
        );
    }
    for entry in [0x400u32, 0x8000_0300, ENTRY + 1, 0x803f_fffc, 0xc000_0400] {
        rom[8..12].copy_from_slice(&entry.to_be_bytes());
        assert_eq!(
            Machine::boot(rom.as_slice(), &mut ram).err(),
            Some(Fault::BadEntry(entry))
        );
    }
    rom[0] = 0;
    assert_eq!(
        Machine::boot(rom.as_slice(), &mut ram).err(),
        Some(Fault::BadMagic)
    );
    assert!(ram.iter().all(|&v| v == 0xaa));
}

fn dma_program(dram: u32, cart: u32) -> [u32; 16] {
    [
        0x3c01_a460, // PI base
        0x3c02_0000 | (dram >> 16),
        0x3442_0000 | (dram & 0xffff),
        0xac22_0000, // PI_DRAM_ADDR
        0x3c03_0000 | (cart >> 16),
        0x3463_0000 | (cart & 0xffff),
        0xac23_0004, // PI_CART_ADDR
        0x2404_0006,
        0xac24_000c, // PI_WR_LEN = 6 triggers a 7-byte transfer
        0x3c05_a430, // MI base
        0x8ca6_0008, // MI_INTR
        0x8c27_0010, // PI_STATUS
        0x2408_0002,
        0xac28_0010, // acknowledge interrupt
        0x8ca9_0008,
        0x8c2a_0010,
    ]
}

#[test]
fn pi_dma_normalizes_partial_words_and_acknowledges_completion() {
    let mut ram = vec![0; RAM_SIZE];
    let code = dma_program(0x800, 0x1000_0022);
    for format in FORMATS {
        let rom = image(&code, format);
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        m.run(code.len() as u32).unwrap();
        assert_eq!(&m.ram()[0x7ff..0x808], b"\0OG TEST\0");
        let r = m.cpu().registers();
        assert_eq!(r[6] & 16, 16);
        assert_eq!(r[7] & 8, 8);
        assert_eq!(r[9] & 16, 0);
        assert_eq!(r[10] & 8, 0);
    }
}

#[test]
fn pi_dma_checks_both_ends_before_copying() {
    let mut ram = vec![0; RAM_SIZE];
    let end = RAM_SIZE as u32 - 4;
    for (dst, src, fault) in [
        (end, 0x1000_0020, Fault::Unmapped(end)),
        (0x800, 0x1000_10fc, Fault::ShortRom),
        (0x800, 0x0800_0020, Fault::Unmapped(0x0800_0020)),
    ] {
        let rom = image(&dma_program(dst, src), Format::Z64);
        let mut m = Machine::boot(rom.as_slice(), &mut ram).unwrap();
        assert_eq!(m.run(16).unwrap_err().fault, fault);
        assert_eq!(m.cpu().pc(), ENTRY + 32);
        assert_eq!(&m.ram()[0x800..0x807], &[0; 7]);
        assert_eq!(&m.ram()[RAM_SIZE - 4..], &[0; 4]);
    }
}

#[test]
fn larger_than_ram_cartridge_is_read_on_demand_and_propagates_io_errors() {
    struct SparseRom(Vec<u8>);

    impl Source for SparseRom {
        fn size(&self) -> u32 {
            64 * 1024 * 1024
        }

        fn read_at(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), Fault> {
            if offset as usize + dst.len() > 0x101000 {
                return Err(Fault::Io);
            }
            dst.fill(0);
            if let Some(bytes) = self.0.get(offset as usize..) {
                let n = bytes.len().min(dst.len());
                dst[..n].copy_from_slice(&bytes[..n]);
            }
            Ok(())
        }
    }

    let rom = SparseRom(image(&[0x3c01_b200, 0x8c22_0000], Format::Z64));
    let mut ram = vec![0; RAM_SIZE];
    let mut m = Machine::boot(rom, &mut ram).unwrap();
    assert_eq!(m.run(2).unwrap_err().fault, Fault::Io);
    assert_eq!(m.cpu().pc(), ENTRY + 4);
}
