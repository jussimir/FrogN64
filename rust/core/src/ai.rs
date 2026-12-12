//! CPU-visible audio DMA timing. No PCM is read from RDRAM or sent to the host.
//! Register layout and clocks: https://ultra64.ca/files/documentation/online-manuals/man/header/rcp.htm
pub(crate) const BASE: u32 = 0x0450_0000;
const LEN: u32 = BASE + 4;
const CONTROL: u32 = BASE + 8;
const STATUS: u32 = BASE + 12;
const DACRATE: u32 = BASE + 16;
pub(crate) const LAST: u32 = BASE + 20; // BITRATE
const MI_INTERRUPT: u32 = 1 << 2;
const BUSY: u32 = 1 << 30;
const FULL: u32 = (1 << 31) | 1; // ai_full appears in both bits on the RCP.

#[derive(Default)]
pub(crate) struct Audio {
    address: u32,
    control: u32,
    dacrate: u32,
    bitrate: u32,
    // Only the lengths of the two DMA buffers affect timing.
    remaining: u32,
    queued: u32,
    clock: u32,
    period: u32,
    fraction: u32,
    carry: u32,
    ticks: u32,
}

impl Audio {
    pub fn set_tv(&mut self, tv: u32) {
        self.clock = match tv {
            0 => 49_656_530, // PAL
            2 => 48_628_316, // MPAL
            _ => 48_681_812, // NTSC
        };
        self.update_rate();
    }

    // Only LEN and STATUS are defined for reads. Other registers return
    // their masked settings, consistent with our other MMIO register banks.
    pub fn read(&self, p: u32) -> u32 {
        match p {
            BASE => self.address,
            LEN => self.remaining,
            CONTROL => self.control,
            STATUS if self.queued != 0 => BUSY | FULL,
            STATUS if self.remaining != 0 => BUSY,
            STATUS => 0,
            DACRATE => self.dacrate,
            LAST => self.bitrate,
            _ => unreachable!(),
        }
    }

    pub fn write(&mut self, p: u32, value: u32, interrupts: &mut u32) {
        if self.clock == 0 {
            self.set_tv(1);
        }
        match p {
            BASE => self.address = value & 0x00ff_fff8,
            LEN => {
                let bytes = value & 0x0003_fff8;
                if bytes == 0 || self.queued != 0 {
                    return;
                }
                if self.remaining == 0 {
                    self.remaining = bytes;
                    self.carry = self.clock - 1;
                    self.schedule();
                } else {
                    self.queued = bytes;
                }
            }
            CONTROL => self.control = value & 1,
            STATUS => *interrupts &= !MI_INTERRUPT,
            DACRATE => {
                self.dacrate = value & 0x3fff;
                self.update_rate();
            }
            // Model sample timing only, not the serial bit clock.
            LAST => self.bitrate = value & 15,
            _ => unreachable!(),
        }
    }

    // One 8-byte transfer covers two 16-bit stereo samples. Convert the
    // video clock to guest cycles once per rate change, not on every tick.
    fn update_rate(&mut self) {
        let numerator = 2 * 93_750_000 * u64::from(self.dacrate + 1);
        let clock = u64::from(self.clock);
        self.period = (numerator / clock) as u32;
        self.fraction = (numerator % clock) as u32;
        self.carry = self.clock - 1;
        // Software may queue data before programming the rate and enabling
        // DMA. For a running stream, apply a new rate at the next 8-byte burst.
        if self.remaining != 0 && self.control == 0 {
            self.schedule();
        }
    }

    // Cumulative rounding up avoids early interrupts and per-sample drift.
    fn schedule(&mut self) {
        self.ticks = self.period;
        self.carry += self.fraction;
        if self.carry >= self.clock {
            self.carry -= self.clock;
            self.ticks += 1;
        }
    }

    #[inline]
    fn active(&self) -> bool {
        self.control != 0 && self.remaining != 0
    }

    /// A batched wait may end on a burst, but never cross the instant an
    /// AI buffer completes and its interrupt can wake the guest.
    #[inline]
    pub fn until_burst(&self) -> u32 {
        if self.active() { self.ticks } else { u32::MAX }
    }

    #[inline]
    pub fn advance(&mut self, steps: u32, interrupts: &mut u32) {
        if !self.active() {
            return;
        }
        debug_assert!(steps <= self.ticks);
        self.ticks -= steps;
        if self.ticks == 0 {
            self.remaining -= 8;
            if self.remaining == 0 {
                *interrupts |= MI_INTERRUPT;
                self.remaining = core::mem::take(&mut self.queued);
            }
            if self.remaining != 0 {
                self.schedule();
            }
        }
    }
}
