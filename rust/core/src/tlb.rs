//! VR4300 translation of 32-bit virtual addresses (NEC manual, chapter 5).
//! A slot maps a pair of pages. An unwritten slot cannot match a probe,
//! whereas an explicitly invalidated page can still have a matching tag.
use crate::Fault;

const ENTRY_HI: u64 = 0xc000_00ff_ffff_e0ff; // region, VPN2, ASID
const GLOBAL: u32 = 1;
const VALID: u32 = 2;
const DIRTY: u32 = 4;

#[derive(Clone, Copy, Default)]
struct Entry {
    hi: u64,
    lo: [u32; 2],
    mask: u32,
}

#[derive(Default)]
pub(crate) struct Tlb {
    entries: [Option<Entry>; 32],
    staging: Entry,
    index: u32,
    wired: u32,
    random_reset: u64,
    pub error_level: bool,
}

impl Tlb {
    // Evaluate Random only on a CP0 read or TLBWR. In this interpreter the
    // counter advances once per retired instruction, with no pipeline stalls.
    fn random(&self, retired: u64) -> u32 {
        let span = 32 - (self.wired & 31);
        31 - (retired.wrapping_sub(self.random_reset) % u64::from(span)) as u32
    }

    pub fn read_register(&self, rd: usize, retired: u64) -> u64 {
        match rd {
            0 => self.index as i32 as u64,
            1 => u64::from(self.random(retired)),
            2 | 3 => u64::from(self.staging.lo[rd - 2]),
            5 => u64::from(self.staging.mask),
            6 => u64::from(self.wired),
            10 => self.staging.hi,
            _ => unreachable!(),
        }
    }

    pub fn write_register(&mut self, rd: usize, value: u64, retired: u64) {
        match rd {
            0 => self.index = value as u32 & 0x8000_003f,
            1 => {} // Random is read-only.
            2 | 3 => self.staging.lo[rd - 2] = value as u32 & 0x03ff_ffff,
            5 => self.staging.mask = value as u32 & 0x01ff_e000,
            6 => {
                self.wired = value as u32 & 63;
                self.random_reset = retired.wrapping_add(1);
            }
            10 => self.staging.hi = value & ENTRY_HI,
            _ => unreachable!(),
        }
    }

    fn lookup(&self, hi: u64) -> Option<usize> {
        self.entries.iter().position(|slot| {
            let Some(entry) = slot else { return false };
            let diff = entry.hi ^ hi;
            diff & !(u64::from(entry.mask) | 0xff) == 0
                && (entry.lo[0] & GLOBAL != 0 || diff & 0xff == 0)
        })
    }

    pub fn probe(&mut self) {
        self.index = self
            .lookup(self.staging.hi)
            .map_or(0x8000_0000, |i| i as u32);
    }

    pub fn read_indexed(&mut self) {
        self.staging = self.entries[(self.index & 31) as usize].unwrap_or_default();
    }

    pub fn install(&mut self, random: bool, retired: u64) -> Result<(), Fault> {
        let index = if random {
            self.random(retired)
        } else {
            self.index & 31
        };
        let mut entry = self.staging;
        // Defined masks encode 4 KiB, 16 KiB, ..., 16 MiB per half.
        if !matches!(entry.mask >> 13, 0 | 3 | 15 | 63 | 255 | 1023 | 4095) {
            return Err(Fault::BadPageMask(entry.mask));
        }
        entry.hi &= !u64::from(entry.mask);
        // The hardware stores one G bit per pair, replicated on TLBR.
        let global = entry.lo[0] & entry.lo[1] & GLOBAL;
        for low in &mut entry.lo {
            *low = (*low & !GLOBAL) | global;
        }
        self.entries[index as usize] = Some(entry);
        Ok(())
    }

    #[inline(never)]
    pub fn translate(&self, addr: u32, write: bool) -> Result<u32, Fault> {
        // In error level only KUSEG is additionally identity mapped.
        if self.error_level && addr < 0x8000_0000 {
            return Ok(addr);
        }
        let hi = (addr as i32 as u64 & ENTRY_HI & !0xff) | (self.staging.hi & 0xff);
        let Some(index) = self.lookup(hi) else {
            return Err(if self.entries.iter().all(Option::is_none) {
                Fault::Unmapped(addr)
            } else {
                Fault::TlbMiss(addr)
            });
        };
        let entry = self.entries[index].as_ref().unwrap();
        let size = (entry.mask >> 1) + 0x1000;
        let low = entry.lo[usize::from(addr & size != 0)];
        if low & VALID == 0 {
            return Err(Fault::TlbInvalid(addr));
        }
        if write && low & DIRTY == 0 {
            return Err(Fault::TlbModified(addr));
        }
        // PFN is always expressed in 4 KiB units. Large pages replace
        // the corresponding low PFN bits with the virtual page offset.
        let offset_mask = size - 1;
        let frame = (low >> 6) << 12;
        Ok((frame & !offset_mask) | (addr & offset_mask))
    }
}
