//! Two explicit startup paths. Neither requires a dump of the PIF ROM.
use crate::{
    Cpu, EXPANDED_RAM_SIZE, Fault, Machine, RAM_SIZE, Source,
    bus::Bus,
    cart::{Cartridge, PAYLOAD},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BootMode {
    /// Load a flat payload at the address specified by the ROM header.
    #[default]
    Direct,
    /// Start executing the cartridge's boot program in SP DMEM after an
    /// emulated IPL2 handoff. IPL3 chooses which payload to load and where.
    Ipl3,
}

/// IPL3 signatures identify families, since NTSC and PAL variants may share
/// boot code. Unknown or custom code keeps its own identity and uses seed 3F.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cic {
    Unknown,
    Nus6101,
    Nus6102,
    Nus7102,
    Nus6103,
    Nus6105,
    Nus6106,
}

impl Cic {
    // CRC-32/ISO-HDLC of the normalized bytes at ROM offsets 0x40..0x1000.
    // Reference: https://fileformats.org/code/firmware/n64/cic/
    fn identify(crc32: u32) -> Self {
        match crc32 {
            0x6170_a4a1 => Self::Nus6101,
            0x90bb_6cb5 => Self::Nus6102,
            0x009e_9ea3 => Self::Nus7102,
            0x0b05_0ee0 => Self::Nus6103,
            0x98bc_2c86 => Self::Nus6105,
            0xacc8_580a => Self::Nus6106,
            _ => Self::Unknown,
        }
    }

    pub fn seed(self) -> u8 {
        match self {
            Self::Nus6103 => 0x78,
            Self::Nus6105 => 0x91,
            Self::Nus6106 => 0x85,
            _ => 0x3f,
        }
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

impl<'a, S: Source> Machine<'a, S> {
    /// Direct boot remains the default for flat images such as Frog Pond.
    pub fn boot(source: S, ram: &'a mut [u8]) -> Result<Self, Fault> {
        Self::boot_with_mode(source, ram, BootMode::Direct)
    }

    pub fn boot_with_mode(source: S, ram: &'a mut [u8], mode: BootMode) -> Result<Self, Fault> {
        if !matches!(ram.len(), RAM_SIZE | EXPANDED_RAM_SIZE) {
            return Err(Fault::BadRamSize);
        }
        let cart = Cartridge::open(source)?;
        let tv: u32 = match cart.header.country {
            b'D' | b'F' | b'I' | b'P' | b'S' | b'U' | b'X' | b'Y' => 0,
            b'B' => 2,
            _ => 1,
        };
        let size = ram.len() as u32;
        let mut bus = Bus::new(ram, cart)?;
        bus.audio.set_tv(tv);
        let ipl3 = &bus.dmem()[0x40..PAYLOAD as usize];
        let ipl3_crc32 = crc32(ipl3);
        let cic = Cic::identify(ipl3_crc32);

        let cpu = match mode {
            BootMode::Direct => {
                let entry = bus.cart.header.entry;
                let start = (entry & 0x1fff_ffff) as usize;
                let len = (bus.cart.source.size() - PAYLOAD).min(1024 * 1024) as usize;
                if entry >> 30 != 2
                    || entry & 3 != 0
                    || start < 0x400
                    || start + len > bus.ram.len()
                {
                    return Err(Fault::BadEntry(entry));
                }
                bus.ram.fill(0);
                bus.cart.read(PAYLOAD, &mut bus.ram[start..start + len])?;
                bus.ram[0x300..0x304].copy_from_slice(&tv.to_be_bytes());
                bus.ram[0x308..0x30c].copy_from_slice(&0xb000_0000u32.to_be_bytes());
                Cpu::new(entry, tv)
            }
            BootMode::Ipl3 => {
                // An explicit request must not silently switch to direct boot.
                if ipl3.iter().all(|&b| b == 0) || ipl3.iter().all(|&b| b == 0xff) {
                    return Err(Fault::MissingIpl3);
                }
                bus.ram.fill(0);
                Cpu::post_ipl2(tv, cic.seed())
            }
        };
        // RI_SELECT reports initialized RDRAM, so IPL3 skips chip training.
        // Supply the size word normally written during that procedure.
        let size_at = if mode == BootMode::Ipl3 && cic == Cic::Nus6105 {
            0x3f0
        } else {
            0x318
        };
        bus.ram[size_at..size_at + 4].copy_from_slice(&size.to_be_bytes());
        Ok(Self {
            cpu,
            bus,
            mode,
            ipl3_crc32,
        })
    }

    pub fn boot_mode(&self) -> BootMode {
        self.mode
    }

    pub fn cic(&self) -> Cic {
        Cic::identify(self.ipl3_crc32)
    }

    /// Fingerprint of the original IPL3, stable after guest writes to DMEM.
    pub fn ipl3_crc32(&self) -> u32 {
        self.ipl3_crc32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_seed_vectors() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        for (crc, cic, seed) in [
            (0x6170_a4a1, Cic::Nus6101, 0x3f),
            (0x90bb_6cb5, Cic::Nus6102, 0x3f),
            (0x009e_9ea3, Cic::Nus7102, 0x3f),
            (0x0b05_0ee0, Cic::Nus6103, 0x78),
            (0x98bc_2c86, Cic::Nus6105, 0x91),
            (0xacc8_580a, Cic::Nus6106, 0x85),
            (0, Cic::Unknown, 0x3f),
        ] {
            assert_eq!(Cic::identify(crc), cic);
            assert_eq!(cic.seed(), seed);
        }
    }
}
