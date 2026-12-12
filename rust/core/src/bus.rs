use crate::{Fault, Source, ai, cart::Cartridge, rsp, si, sp, tlb::Tlb, video::Video};

const ROM: u32 = 0x1000_0000;
const SP: u32 = 0x0400_0000;
const VI: u32 = 0x0440_0000;
const PI: u32 = 0x0460_0000;
const RI: u32 = 0x0470_0000;
const DD_ASIC_STATUS: u32 = 0x0500_0508;

pub(crate) struct Bus<'a, S> {
    pub ram: &'a mut [u8],
    pub cart: Cartridge<S>,
    pub video: Video,
    pub audio: ai::Audio,
    pub serial: si::Serial,
    pub tlb: Tlb,
    sp: [u8; 8192],
    sp_regs: sp::Registers,
    ri: [u32; 8],
    pi: [u32; 13],
    mi_mode: u32,
    interrupts: u32,
    mask: u32,
}

impl<'a, S: Source> Bus<'a, S> {
    #[inline]
    fn physical(&self, addr: u32, width: usize, write: bool) -> Result<u32, Fault> {
        if addr as usize & (width - 1) != 0 {
            return Err(Fault::Alignment(addr));
        }
        // Preserve the direct KSEG0/KSEG1 path for code and MMIO.
        if addr >> 30 == 2 {
            return Ok(addr & 0x1fff_ffff);
        }
        self.tlb.translate(addr, write)
    }

    pub fn new(ram: &'a mut [u8], cart: Cartridge<S>) -> Result<Self, Fault> {
        let mut bus = Self {
            ram,
            cart,
            video: Video::default(),
            audio: ai::Audio::default(),
            sp: [0; 8192],
            sp_regs: sp::Registers::default(),
            // RAM is pre-initialized. RI_SELECT reports a configured RDRAM
            // interface so IPL3 can use the warm initialization path.
            ri: [0, 0, 0, 0x14, 0, 0, 0, 0],
            pi: [0; 13],
            serial: si::Serial::new(),
            tlb: Tlb::default(),
            mi_mode: 0,
            interrupts: 0,
            mask: 0,
        };
        bus.cart.read(0, &mut bus.sp[..4096])?;
        // The PIF handoff already set the Domain 1 bus timings from the ROM.
        bus.pi[5] = u32::from(bus.sp[3]); // LAT
        bus.pi[6] = u32::from(bus.sp[2]); // PWD
        bus.pi[7] = u32::from(bus.sp[1] & 15); // PGS
        bus.pi[8] = u32::from((bus.sp[1] >> 4) & 3); // RLS
        Ok(bus)
    }

    pub fn dmem(&self) -> &[u8] {
        &self.sp[..4096]
    }

    pub fn rsp_stats(&self) -> rsp::RspStats {
        self.sp_regs.hle.stats()
    }

    #[inline]
    pub fn advance(&mut self, steps: u32) {
        self.audio.advance(steps, &mut self.interrupts);
        if self.video.advance(steps) {
            self.interrupts |= 8;
        }
    }

    /// Peek only at RAM, never at a device or a cartridge. Both words must
    /// share a page so that the pair has one translation and no MMIO effects.
    pub fn is_idle_pair(&self, addr: u32) -> bool {
        if addr & 0xfff > 0xff8 {
            return false;
        }
        let Ok(p) = self.physical(addr, 4, false) else {
            return false;
        };
        // beq zero,zero,-1 / nop
        self.ram
            .get(p as usize..)
            .is_some_and(|tail| tail.starts_with(&[0x10, 0, 0xff, 0xff, 0, 0, 0, 0]))
    }

    pub fn irq(&self) -> bool {
        self.interrupts & self.mask != 0
    }

    pub fn reservation_addr(&self, addr: u32, size: usize, write: bool) -> Result<u32, Fault> {
        let p = self.physical(addr, size, write)?;
        if (p as usize) < self.ram.len() {
            Ok(p)
        } else if (SP..sp::MEM_ADDR).contains(&p) {
            Ok(SP | (p & 0x1fff))
        } else {
            Err(Fault::Unmapped(addr))
        }
    }

    #[inline]
    pub fn read<const N: usize>(&mut self, addr: u32) -> Result<[u8; N], Fault> {
        let p = self.physical(addr, N, false)?;
        self.read_physical(addr, p)
    }

    // For unaligned stores, check write permission before the merge reads a
    // potentially side-effecting MMIO register. Report the original address.
    pub fn merge_read<const N: usize>(&mut self, addr: u32, write: bool) -> Result<[u8; N], Fault> {
        let p = self.physical(addr, 1, write)? & !(N as u32 - 1);
        self.read_physical(addr, p)
    }

    #[inline]
    fn read_physical<const N: usize>(&mut self, addr: u32, p: u32) -> Result<[u8; N], Fault> {
        let mut out = [0; N];
        if let Some(src) = self.ram.get(p as usize..).and_then(|tail| tail.get(..N)) {
            out.copy_from_slice(src);
        } else if (SP..sp::MEM_ADDR).contains(&p) {
            let i = (p & 0x1fff) as usize;
            out.copy_from_slice(&self.sp[i..i + N]);
        } else if (ROM..0x1fc0_0000).contains(&p) {
            self.cart.read(p - ROM, &mut out)?;
        } else if N == 4 {
            let word = match p {
                sp::MEM_ADDR..=sp::SEMAPHORE | sp::PC => self.sp_regs.read(p),
                rsp::DP_START..=rsp::DP_LAST => self.sp_regs.hle.read(p),
                RI..=0x0470_001c => self.ri[((p - RI) / 4) as usize],
                0x0430_0000 => self.mi_mode,
                0x0430_0004 => 0x0202_0102,
                0x0430_0008 => self.interrupts,
                0x0430_000c => self.mask,
                VI..=0x0440_0034 => self.video.regs[((p - VI) / 4) as usize],
                ai::BASE..=ai::LAST => self.audio.read(p),
                PI..=0x0460_0030 => self.pi[((p - PI) / 4) as usize],
                si::DRAM => self.serial.dram,
                si::STATUS => u32::from(self.interrupts & si::MI_INTERRUPT != 0) << 12,
                si::PIF..=si::PIF_LAST => self.serial.read_pif(p),
                DD_ASIC_STATUS => u32::MAX, // No disk drive on the expansion bus.
                _ => return Err(Fault::Unmapped(addr)),
            };
            out.copy_from_slice(&word.to_be_bytes());
        } else {
            return Err(Fault::Unmapped(addr));
        }
        Ok(out)
    }

    #[inline]
    pub fn write<const N: usize>(&mut self, addr: u32, data: [u8; N]) -> Result<(), Fault> {
        let p = self.physical(addr, N, true)?;
        if let Some(dst) = self
            .ram
            .get_mut(p as usize..)
            .and_then(|tail| tail.get_mut(..N))
        {
            dst.copy_from_slice(&data);
        } else if (SP..sp::MEM_ADDR).contains(&p) {
            let i = (p & 0x1fff) as usize;
            self.sp[i..i + N].copy_from_slice(&data);
        } else if (ROM..0x1fc0_0000).contains(&p) {
            return Err(Fault::ReadOnly(addr));
        } else if N == 4 {
            let value = u32::from_be_bytes(data.as_slice().try_into().unwrap());
            match p {
                sp::MEM_ADDR..=sp::SEMAPHORE | sp::PC | rsp::DP_START..=rsp::DP_LAST => {
                    self.sp_regs
                        .write(p, value, &mut self.sp, self.ram, &mut self.interrupts)?;
                }
                RI..=0x0470_001c => self.ri[((p - RI) / 4) as usize] = value,
                0x0430_0000 => {
                    // INIT_LENGTH is stored directly, three mode flags use
                    // individual clear/set commands and bit 11 acknowledges DP.
                    self.mi_mode = (self.mi_mode & !0x7f) | (value & 0x7f);
                    for (command, flag) in [(7, 7), (9, 8), (12, 9)] {
                        if value & (1 << command) != 0 {
                            self.mi_mode &= !(1 << flag);
                        }
                        if value & (2 << command) != 0 {
                            self.mi_mode |= 1 << flag;
                        }
                    }
                    if value & (1 << 11) != 0 {
                        self.interrupts &= !(1 << 5);
                    }
                }
                0x0430_000c => {
                    for i in 0..6 {
                        if value & (1 << (2 * i)) != 0 {
                            self.mask &= !(1 << i);
                        }
                        if value & (2 << (2 * i)) != 0 {
                            self.mask |= 1 << i;
                        }
                    }
                }
                0x0440_0010 => self.interrupts &= !8,
                VI..=0x0440_0034 => self.video.regs[((p - VI) / 4) as usize] = value,
                ai::BASE..=ai::LAST => self.audio.write(p, value, &mut self.interrupts),
                PI => self.pi[0] = value & 0xff_fffe,
                0x0460_0004 => self.pi[1] = value & !1,
                0x0460_000c => self.pi_dma((value & 0xff_ffff) + 1)?,
                0x0460_0010 => {
                    if value & 2 != 0 {
                        self.pi[4] &= !8;
                        self.interrupts &= !16;
                    }
                }
                0x0460_0014..=0x0460_0030 => {
                    let i = ((p - PI) / 4) as usize;
                    let mask = [0xff, 0xff, 0xf, 0x3][(i - 5) % 4];
                    self.pi[i] = value & mask;
                }
                si::DRAM => self.serial.dram = value & 0xff_fff8,
                si::READ | si::WRITE => {
                    self.serial.dma(p, value, self.ram)?;
                    self.interrupts |= si::MI_INTERRUPT;
                }
                si::STATUS => self.interrupts &= !si::MI_INTERRUPT,
                si::PIF..=si::PIF_LAST => self.serial.write_pif(p, value, &mut self.interrupts),
                _ => return Err(Fault::Unmapped(addr)),
            }
        } else {
            return Err(Fault::Unmapped(addr));
        }
        Ok(())
    }

    // Synchronous cart -> RDRAM only. Keep the transfer in bounds before issuing I/O.
    fn pi_dma(&mut self, len: u32) -> Result<(), Fault> {
        let start = self.pi[0] as usize;
        let cart = self.pi[1];
        if !(ROM..0x1fc0_0000).contains(&cart) {
            return Err(Fault::Unmapped(cart));
        }
        let dst = self
            .ram
            .get_mut(start..start + len as usize)
            .ok_or(Fault::Unmapped(self.pi[0]))?;
        self.cart.read(cart - ROM, dst)?;
        self.pi[0] += len;
        self.pi[1] += len;
        self.pi[4] |= 8;
        self.interrupts |= 16;
        Ok(())
    }
}
