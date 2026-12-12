//! VR4300 interpreter. Unsupported operations stop at the offending PC.
use crate::{Fault, Source, bus::Bus, fpu::Fpu};

pub struct Cpu {
    regs: [u64; 32],
    hi: u64,
    lo: u64,
    pc: u32,
    next: u32,
    delay: bool,
    retired: u64,
    idle: u64,
    cp0: [u32; 32],
    fpu: Fpu,
    reservation: Option<u32>,
}

#[inline]
fn sx(word: u32) -> u64 {
    word as i32 as u64
}

impl Cpu {
    pub(crate) fn new(entry: u32, tv: u32) -> Self {
        let mut regs = [0; 32];
        regs[20] = tv as u64;
        regs[29] = sx(0xa400_1ff0);
        let mut cp0 = [0; 32];
        cp0[12] = 0x3400_0000;
        cp0[15] = 0x0000_0b00;
        cp0[16] = 0x7006_e463;
        Self {
            regs,
            hi: 0,
            lo: 0,
            pc: entry,
            next: entry + 4,
            delay: false,
            retired: 0,
            idle: 0,
            cp0,
            fpu: Fpu::default(),
            reservation: None,
        }
    }

    /// IPL2 leaves the header and IPL3 in SP DMEM. Cold boot from a cartridge
    /// sets s3=0 (cart), s4=TV, s5=0 (cold), s6=seed and s7=0 (version).
    pub(crate) fn post_ipl2(tv: u32, seed: u8) -> Self {
        let mut cpu = Self::new(0xa400_0040, tv);
        cpu.regs[22] = u64::from(seed);
        cpu
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }
    pub fn in_delay_slot(&self) -> bool {
        self.delay
    }
    pub fn registers(&self) -> &[u64; 32] {
        &self.regs
    }
    pub fn retired(&self) -> u64 {
        self.retired
    }

    /// Instructions accounted for in whole iterations of a side-effect-free spin.
    pub fn idle_instructions(&self) -> u64 {
        self.idle
    }

    pub(crate) fn advance_idle<S: Source>(&mut self, bus: &mut Bus<'_, S>, budget: u32) -> u32 {
        let (branch, slot) = if self.delay {
            (self.next, self.pc)
        } else {
            (self.pc, self.next)
        };
        if slot != branch.wrapping_add(4) || !bus.is_idle_pair(branch) {
            return 0;
        }
        let cause = (self.cp0[13] & !0x400) | (u32::from(bus.irq()) << 10);
        let status = self.cp0[12];
        if status & 7 == 1 && status & cause & 0xff00 != 0 {
            return 0;
        }
        // A whole pair leaves PC and the delay-slot state unchanged. Stop at
        // the next AI burst or scanline. Leave Compare to the scalar path so
        // that even an interrupt in the slot sees the original branch EPC.
        let mut pairs = budget
            .min(bus.video.until_scanline())
            .min(bus.audio.until_burst())
            / 2;
        let until_compare = self.cp0[11].wrapping_sub(self.cp0[9]);
        if until_compare != 0 {
            pairs = pairs.min(until_compare - 1);
        }
        if pairs == 0 {
            return 0;
        }
        let steps = pairs * 2;
        self.cp0[13] = cause;
        self.cp0[9] = self.cp0[9].wrapping_add(pairs);
        self.retired = self.retired.wrapping_add(u64::from(steps));
        self.idle = self.idle.wrapping_add(u64::from(steps));
        bus.advance(steps);
        steps
    }

    // External MI interrupts use IP2, the Count/Compare timer uses IP7.
    // Preserve a branch and its slot as a unit when resuming via ERET.
    #[inline]
    fn check_interrupt(&mut self, external: bool) {
        self.cp0[13] = (self.cp0[13] & !0x400) | ((external as u32) << 10);
        let status = self.cp0[12];
        if status & 7 != 1 || status & self.cp0[13] & 0xff00 == 0 {
            return;
        }
        self.enter_exception(0);
    }

    fn enter_exception(&mut self, cause: u32) {
        self.enter_exception_at(cause, 0x180);
    }

    fn enter_exception_at(&mut self, cause: u32, offset: u32) {
        let status = self.cp0[12];
        // Nested exceptions leave the original EPC and branch-delay bit intact.
        if status & 2 == 0 {
            self.cp0[14] = if self.delay {
                self.pc.wrapping_sub(4)
            } else {
                self.pc
            };
            self.cp0[13] = (self.cp0[13] & 0xff00) | ((self.delay as u32) << 31);
        }
        self.cp0[13] = (self.cp0[13] & 0x8000_ff00) | cause;
        self.cp0[12] |= 2;
        let base = if status & (1 << 22) != 0 {
            0xbfc0_0200
        } else {
            0x8000_0000
        };
        self.pc = base + offset;
        self.next = self.pc + 4;
        self.delay = false;
        self.reservation = None;
    }

    #[cold]
    fn handle_fault<S: Source>(
        &mut self,
        bus: &mut Bus<'_, S>,
        fault: Fault,
        store: bool,
    ) -> Result<(), Fault> {
        let access_code = if store { 3 } else { 2 }; // TLBS / TLBL (including fetch)
        let (addr, code, refill) = match fault {
            Fault::TlbMiss(addr) => (addr, access_code, self.cp0[12] & 2 == 0),
            Fault::TlbInvalid(addr) => (addr, access_code, false),
            Fault::TlbModified(addr) => (addr, 1, false),
            _ => return Err(fault),
        };
        // Only a first-level miss uses the 32-bit refill vector. With no
        // handler in the RAM vector slot, retain the original diagnostic
        // instead of executing empty RAM and falling into unrelated code.
        let offset = if refill { 0 } else { 0x180 };
        if self.cp0[12] & (1 << 22) == 0 && bus.ram[offset..offset + 0x80].iter().all(|&b| b == 0) {
            return Err(if bus.tlb.is_empty() {
                Fault::Unmapped(addr)
            } else {
                fault
            });
        }
        bus.tlb.record_fault(addr);
        self.enter_exception_at(code << 2, offset as u32);
        Ok(())
    }

    #[inline]
    pub(crate) fn step<S: Source>(&mut self, bus: &mut Bus<'_, S>) -> Result<(), Fault> {
        self.check_interrupt(bus.irq());
        let ins = match bus.read(self.pc) {
            Ok(bytes) => u32::from_be_bytes(bytes),
            Err(fault) => return self.handle_fault(bus, fault, false),
        };
        if let Err(fault) = self.execute(bus, ins) {
            let store = matches!(ins >> 26, 40..=46 | 56 | 57 | 60 | 61 | 63);
            return self.handle_fault(bus, fault, store);
        }
        Ok(())
    }

    fn execute<S: Source>(&mut self, bus: &mut Bus<'_, S>, ins: u32) -> Result<(), Fault> {
        let op = ins >> 26;
        let rs = (ins >> 21 & 31) as usize;
        let rt = (ins >> 16 & 31) as usize;
        let rd = (ins >> 11 & 31) as usize;
        let sa = ins >> 6 & 31;
        let a = self.regs[rs];
        let b = self.regs[rt];
        let imm = ins as u16 as u64;
        let simm = ins as i16 as u64;
        let addr = (a as u32).wrapping_add(simm as u32);
        let mut pc = self.next;
        let mut next = pc.wrapping_add(4);
        let mut delay = false;
        let link = sx(self.pc.wrapping_add(8));
        let unsupported = Fault::Unsupported(ins);
        let status = self.cp0[12];
        if matches!(op, 17 | 49 | 53 | 57 | 61) && status & (1 << 29) == 0 {
            // CU1 is clear. Coprocessor unusable takes precedence over memory faults.
            self.enter_exception((1 << 28) | (11 << 2));
            return Ok(());
        }
        match op {
            0 => {
                let f = ins & 63;
                let v = match f {
                    0 => Some(sx((b as u32) << sa)),
                    2 => Some(sx((b as u32) >> sa)),
                    3 => Some((b as i32 >> sa) as u64),
                    4 => Some(sx((b as u32) << (a & 31))),
                    6 => Some(sx((b as u32) >> (a & 31))),
                    7 => Some((b as i32 >> (a & 31)) as u64),
                    8 | 9 => {
                        delay = true;
                        next = a as u32;
                        (f == 9).then_some(link)
                    }
                    12 => return Err(Fault::Syscall),
                    13 => return Err(Fault::Break),
                    15 => None, // SYNC: all memory transactions are synchronous.
                    16 => Some(self.hi),
                    17 => {
                        self.hi = a;
                        None
                    }
                    18 => Some(self.lo),
                    19 => {
                        self.lo = a;
                        None
                    }
                    20 => Some(b << (a & 63)),
                    22 => Some(b >> (a & 63)),
                    23 => Some((b as i64 >> (a & 63)) as u64),
                    24..=31 => {
                        (self.lo, self.hi) = mul_div(f, a, b);
                        None
                    }
                    32 => Some((a as i32).checked_add(b as i32).ok_or(Fault::Overflow)? as u64),
                    33 => Some(sx((a as u32).wrapping_add(b as u32))),
                    34 => Some((a as i32).checked_sub(b as i32).ok_or(Fault::Overflow)? as u64),
                    35 => Some(sx((a as u32).wrapping_sub(b as u32))),
                    36 => Some(a & b),
                    37 => Some(a | b),
                    38 => Some(a ^ b),
                    39 => Some(!(a | b)),
                    42 => Some(((a as i64) < b as i64) as u64),
                    43 => Some((a < b) as u64),
                    44 => Some((a as i64).checked_add(b as i64).ok_or(Fault::Overflow)? as u64),
                    45 => Some(a.wrapping_add(b)),
                    46 => Some((a as i64).checked_sub(b as i64).ok_or(Fault::Overflow)? as u64),
                    47 => Some(a.wrapping_sub(b)),
                    56 => Some(b << sa),
                    58 => Some(b >> sa),
                    59 => Some((b as i64 >> sa) as u64),
                    60 => Some(b << (sa + 32)),
                    62 => Some(b >> (sa + 32)),
                    63 => Some((b as i64 >> (sa + 32)) as u64),
                    _ => return Err(unsupported),
                };
                if let Some(v) = v {
                    self.regs[rd] = v;
                }
            }
            2 | 3 => {
                if op == 3 {
                    self.regs[31] = link;
                }
                delay = true;
                next = (pc & 0xf000_0000) | ((ins & 0x03ff_ffff) << 2);
            }
            1 | 4..=7 | 17 | 20..=23 if op != 17 || rs == 8 => {
                let (take, likely) = if op == 17 {
                    if rt > 3 {
                        return Err(unsupported);
                    }
                    (self.fpu.condition() == (rt & 1 != 0), rt & 2 != 0)
                } else if op == 1 {
                    if !matches!(rt, 0..=3 | 16..=19) {
                        return Err(unsupported);
                    }
                    if rt & 16 != 0 {
                        self.regs[31] = link;
                    }
                    (((a as i64) < 0) == (rt & 1 == 0), rt & 2 != 0)
                } else {
                    let take = match op & 3 {
                        0 => a == b,
                        1 => a != b,
                        2 => a as i64 <= 0,
                        _ => a as i64 > 0,
                    };
                    (take, op >= 20)
                };
                if !take && likely {
                    pc = next;
                    next = next.wrapping_add(4);
                } else {
                    delay = true;
                    if take {
                        next = pc.wrapping_add((simm as u32) << 2);
                    }
                }
            }
            8 => self.regs[rt] = (a as i32).checked_add(simm as i32).ok_or(Fault::Overflow)? as u64,
            9 => self.regs[rt] = sx(addr),
            10 => self.regs[rt] = ((a as i64) < simm as i64) as u64,
            11 => self.regs[rt] = (a < simm) as u64,
            12 => self.regs[rt] = a & imm,
            13 => self.regs[rt] = a | imm,
            14 => self.regs[rt] = a ^ imm,
            15 => self.regs[rt] = sx((imm as u32) << 16),
            16 => match rs {
                0 | 1 if matches!(rd, 0..=6 | 8 | 10 | 20) => {
                    let val = bus.tlb.read_register(rd, self.retired);
                    self.regs[rt] = if rs == 0 { sx(val as u32) } else { val };
                }
                4 | 5 if matches!(rd, 0..=6 | 8 | 10 | 20) => {
                    let val = if rs == 4 { sx(b as u32) } else { b };
                    bus.tlb.write_register(rd, val, self.retired);
                }
                0 => self.regs[rt] = sx(self.cp0[rd]),
                4 => {
                    if rd == 13 {
                        // Only the two software interrupt bits are writable.
                        self.cp0[13] = (self.cp0[13] & !0x300) | (b as u32 & 0x300);
                    } else {
                        self.cp0[rd] = b as u32;
                    }
                    if rd == 12 {
                        bus.tlb.error_level = self.cp0[12] & 4 != 0;
                    }
                    if rd == 11 {
                        self.cp0[13] &= !0x8000;
                    }
                }
                16 if ins == 0x4200_0001 => bus.tlb.read_indexed(),
                16 if ins == 0x4200_0002 => bus.tlb.install(false, self.retired)?,
                16 if ins == 0x4200_0006 => bus.tlb.install(true, self.retired)?,
                16 if ins == 0x4200_0008 => bus.tlb.probe(),
                16 if ins == 0x4200_0018 => {
                    let error = self.cp0[12] & 4 != 0;
                    pc = self.cp0[if error { 30 } else { 14 }];
                    self.cp0[12] &= if error { !4 } else { !2 };
                    bus.tlb.error_level = false;
                    next = pc.wrapping_add(4);
                    self.reservation = None;
                }
                _ => return Err(unsupported),
            },
            17 => match rs {
                0 => self.regs[rt] = sx(self.fpu.read_word(rd, status)),
                1 => self.regs[rt] = self.fpu.read_double(rd, status),
                2 => {
                    self.regs[rt] = sx(match rd {
                        0 => 0xa00, // FCR0 implementation and revision
                        31 => self.fpu.control(),
                        _ => return Err(unsupported),
                    })
                }
                4 => self.fpu.write_word(rd, status, b as u32),
                5 => self.fpu.write_double(rd, status, b),
                6 if rd == 0 => {} // FCR0 is read-only.
                6 | 16..=31 => {
                    let result = if rs == 6 {
                        if rd != 31 {
                            return Err(unsupported);
                        }
                        self.fpu.write_control(b as u32)
                    } else {
                        self.fpu.compute(ins, status)
                    };
                    if result.is_err() {
                        self.enter_exception(15 << 2);
                        return Ok(());
                    }
                }
                _ => return Err(unsupported),
            },
            24 => {
                self.regs[rt] = (a as i64).checked_add(simm as i64).ok_or(Fault::Overflow)? as u64
            }
            25 => self.regs[rt] = a.wrapping_add(simm),
            26 | 27 => {
                let m = u64::from_be_bytes(bus.merge_read(addr, false)?);
                self.regs[rt] = merge(m, b, addr, 8, op == 26, false);
            }
            32 => self.regs[rt] = i8::from_be_bytes(bus.read(addr)?) as u64,
            33 => self.regs[rt] = i16::from_be_bytes(bus.read(addr)?) as u64,
            34 | 38 => {
                let m = u32::from_be_bytes(bus.merge_read(addr, false)?);
                self.regs[rt] = sx(merge(m as u64, b, addr, 4, op == 34, false) as u32);
            }
            35 | 48 => {
                if op == 48 {
                    self.reservation = Some(bus.reservation_addr(addr, 4, false)?);
                }
                self.regs[rt] = i32::from_be_bytes(bus.read(addr)?) as u64;
            }
            36 => self.regs[rt] = u8::from_be_bytes(bus.read(addr)?) as u64,
            37 => self.regs[rt] = u16::from_be_bytes(bus.read(addr)?) as u64,
            39 => self.regs[rt] = u32::from_be_bytes(bus.read(addr)?) as u64,
            40..=46 => {
                match op {
                    40 => bus.write(addr, (b as u8).to_be_bytes())?,
                    41 => bus.write(addr, (b as u16).to_be_bytes())?,
                    42 | 46 => {
                        let m = u32::from_be_bytes(bus.merge_read(addr, true)?);
                        let v = merge(b, m as u64, addr, 4, op == 42, true);
                        bus.write(addr & !3, (v as u32).to_be_bytes())?;
                    }
                    43 => bus.write(addr, (b as u32).to_be_bytes())?,
                    _ => {
                        let m = u64::from_be_bytes(bus.merge_read(addr, true)?);
                        let v = merge(b, m, addr, 8, op == 44, true);
                        bus.write(addr & !7, v.to_be_bytes())?;
                    }
                }
                self.reservation = None;
            }
            47 => {} // CACHE: no separate instruction/data caches in this interpreter.
            49 => self
                .fpu
                .write_word(rt, status, u32::from_be_bytes(bus.read(addr)?)),
            53 => self
                .fpu
                .write_double(rt, status, u64::from_be_bytes(bus.read(addr)?)),
            57 | 61 => {
                if op == 57 {
                    bus.write(addr, self.fpu.read_word(rt, status).to_be_bytes())?;
                } else {
                    bus.write(addr, self.fpu.read_double(rt, status).to_be_bytes())?;
                }
                self.reservation = None;
            }
            52 | 55 => {
                if op == 52 {
                    self.reservation = Some(bus.reservation_addr(addr, 8, false)?);
                }
                self.regs[rt] = u64::from_be_bytes(bus.read(addr)?);
            }
            56 | 60 => {
                let ok = self.reservation
                    == Some(bus.reservation_addr(addr, if op == 56 { 4 } else { 8 }, true)?);
                if ok {
                    if op == 56 {
                        bus.write(addr, (b as u32).to_be_bytes())?;
                    } else {
                        bus.write(addr, b.to_be_bytes())?;
                    }
                }
                self.regs[rt] = ok as u64;
                self.reservation = None;
            }
            63 => {
                bus.write(addr, b.to_be_bytes())?;
                self.reservation = None;
            }
            _ => return Err(unsupported),
        }
        self.pc = pc;
        self.next = next;
        self.delay = delay;
        self.regs[0] = 0;
        bus.advance(1);
        self.retired = self.retired.wrapping_add(1);
        if self.retired & 1 == 0 {
            self.cp0[9] = self.cp0[9].wrapping_add(1);
            if self.cp0[9] == self.cp0[11] {
                self.cp0[13] |= 0x8000;
            }
        }
        Ok(())
    }
}

// Big-endian LWL/LWR, LDL/LDR and their store counterparts.
fn merge(src: u64, dst: u64, addr: u32, bytes: u32, left: bool, store: bool) -> u64 {
    let at = addr & (bytes - 1);
    let shift = if left { at } else { bytes - 1 - at } * 8;
    let mask = u64::MAX >> (64 - 8 * bytes);
    let (bits, replace) = if left != store {
        (src << shift, mask << shift)
    } else {
        ((src & mask) >> shift, mask >> shift)
    };
    (dst & !replace) | bits
}

fn mul_div(f: u32, mut a: u64, mut b: u64) -> (u64, u64) {
    let word = f < 28;
    let signed = f & 1 == 0;
    if word {
        if signed {
            a = sx(a as u32);
            b = sx(b as u32);
        } else {
            a = a as u32 as u64;
            b = b as u32 as u64;
        }
    }
    let (lo, hi) = if f & 2 == 0 {
        if word {
            let product = a.wrapping_mul(b);
            (product, product >> 32)
        } else {
            let product = if signed {
                ((a as i64 as i128) * (b as i64 as i128)) as u128
            } else {
                a as u128 * b as u128
            };
            (product as u64, (product >> 64) as u64)
        }
    } else if b == 0 {
        (
            if signed && (a as i64) < 0 {
                1
            } else {
                u64::MAX
            },
            a,
        )
    } else if signed {
        (
            (a as i64).wrapping_div(b as i64) as u64,
            (a as i64).wrapping_rem(b as i64) as u64,
        )
    } else {
        (a / b, a % b)
    };
    if word {
        (sx(lo as u32), sx(hi as u32))
    } else {
        (lo, hi)
    }
}
