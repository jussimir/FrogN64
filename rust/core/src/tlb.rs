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
    context: u64,
    xcontext: u64,
    bad_vaddr: u64,
    pub error_level: bool,
}

const CONTEXT_BASE: u64 = !0x7f_ffff;
const XCONTEXT_BASE: u64 = !0x1_ffff_ffff;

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
            4 => self.context,
            5 => u64::from(self.staging.mask),
            6 => u64::from(self.wired),
            8 => self.bad_vaddr,
            10 => self.staging.hi,
            20 => self.xcontext,
            _ => unreachable!(),
        }
    }

    pub fn write_register(&mut self, rd: usize, value: u64, retired: u64) {
        match rd {
            0 => self.index = value as u32 & 0x8000_003f,
            1 => {} // Random is read-only.
            2 | 3 => self.staging.lo[rd - 2] = value as u32 & 0x03ff_ffff,
            4 => self.context = (value & CONTEXT_BASE) | (self.context & !CONTEXT_BASE),
            5 => self.staging.mask = value as u32 & 0x01ff_e000,
            6 => {
                self.wired = value as u32 & 63;
                self.random_reset = retired.wrapping_add(1);
            }
            8 => {} // BadVAddr is read-only.
            10 => self.staging.hi = value & ENTRY_HI,
            20 => self.xcontext = (value & XCONTEXT_BASE) | (self.xcontext & !XCONTEXT_BASE),
            _ => unreachable!(),
        }
    }

    fn tag(&self, addr: u32) -> u64 {
        (addr as i32 as u64 & ENTRY_HI & !0xff) | (self.staging.hi & 0xff)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(Option::is_none)
    }

    // VR4300 manual 6.4.8. Both context registers address pairs of PTEs.
    // Keep the guest's page table bases and current ASID across the fault.
    pub fn record_fault(&mut self, addr: u32) {
        self.bad_vaddr = addr as i32 as u64;
        self.staging.hi = self.tag(addr);
        let vpn = self.bad_vaddr >> 9;
        self.context = (self.context & CONTEXT_BASE) | (vpn & 0x007f_fff0);
        self.xcontext =
            (self.xcontext & XCONTEXT_BASE) | ((self.bad_vaddr >> 62) << 31) | (vpn & 0x7fff_fff0);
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
        let index = self.lookup(self.tag(addr)).ok_or(Fault::TlbMiss(addr))?;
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
