//! CPU-visible signal processor registers. DMA completes synchronously.
//! Clearing HALT requires a running RSP, which this interpreter does not supply.
use crate::Fault;

pub(super) const MEM_ADDR: u32 = 0x0404_0000;
const DRAM_ADDR: u32 = 0x0404_0004;
const RD_LEN: u32 = 0x0404_0008;
const WR_LEN: u32 = 0x0404_000c;
const STATUS: u32 = 0x0404_0010;
const DMA_FULL: u32 = 0x0404_0014;
const DMA_BUSY: u32 = 0x0404_0018;
pub(super) const SEMAPHORE: u32 = 0x0404_001c;
pub(super) const PC: u32 = 0x0408_0000;

const BANK: usize = 4096;
const DRAM_LIMIT: usize = 1 << 24;

#[derive(Default)]
pub(super) struct Registers {
    // Address writes stage a transfer. Reads expose the last completed one.
    pending_sp: usize,
    pending_ram: usize,
    end_sp: u32,
    end_ram: u32,
    remaining: u32,
    flags: u32,
    semaphore: bool,
    pc: u32,
}

impl Registers {
    pub fn read(&mut self, addr: u32) -> u32 {
        match addr {
            MEM_ADDR => self.end_sp,
            DRAM_ADDR => self.end_ram,
            RD_LEN | WR_LEN => self.remaining,
            STATUS => self.flags | 1, // HALT
            DMA_FULL | DMA_BUSY => 0,
            SEMAPHORE => u32::from(core::mem::replace(&mut self.semaphore, true)),
            PC => self.pc,
            _ => unreachable!(),
        }
    }

    pub fn write(
        &mut self,
        addr: u32,
        value: u32,
        memory: &mut [u8; 8192],
        ram: &mut [u8],
        interrupts: &mut u32,
    ) -> Result<(), Fault> {
        match addr {
            MEM_ADDR => self.pending_sp = (value & 0x1ff8) as usize,
            DRAM_ADDR => self.pending_ram = (value & 0x00ff_fff8) as usize,
            RD_LEN | WR_LEN => self.dma(addr == RD_LEN, value, memory, ram),
            STATUS => {
                if value & 3 == 1 {
                    return Err(Fault::RspStart(self.pc));
                }
                // Command pairs encode clear, set, or no change when both match.
                command(interrupts, 0, value >> 3);
                // SSTEP, INTR_BREAK and SIG0..SIG7.
                for i in 0..10 {
                    command(&mut self.flags, 5 + i, value >> (5 + 2 * i));
                }
            }
            DMA_FULL | DMA_BUSY => {} // Read only.
            SEMAPHORE => self.semaphore = false,
            PC => self.pc = value & 0xffc,
            _ => unreachable!(),
        }
        Ok(())
    }

    fn dma(&mut self, read: bool, descriptor: u32, memory: &mut [u8; 8192], ram: &mut [u8]) {
        // LEN and COUNT encode size minus one. Transfers use 64-bit words.
        let len = (descriptor as usize & 0xff8) + 8;
        let rows = ((descriptor as usize >> 12) & 0xff) + 1;
        let skip = (descriptor as usize >> 20) & 0xff8;
        let bank = self.pending_sp & BANK;
        let mut offset = self.pending_sp & (BANK - 1);
        let mut dram = self.pending_ram;
        let installed = ram.len();
        for row in 0..rows {
            if row != 0 {
                dram = (dram + skip) & (DRAM_LIMIT - 1);
            }
            let mut left = len;
            while left != 0 {
                // Only the low 12 SP address bits advance. A DMA can circle the
                // same bank many times without crossing between IMEM and DMEM.
                let n = left.min(BANK - offset).min(DRAM_LIMIT - dram);
                let local = &mut memory[bank + offset..bank + offset + n];
                // Missing RDRAM reads as zero. In particular, libdragon uses
                // this behavior to clear IMEM during IPL3. Writes are discarded.
                let remote = &mut ram[dram.min(installed)..(dram + n).min(installed)];
                if read {
                    local[..remote.len()].copy_from_slice(remote);
                    local[remote.len()..].fill(0);
                } else {
                    remote.copy_from_slice(&local[..remote.len()]);
                }
                offset = (offset + n) & (BANK - 1);
                dram = (dram + n) & (DRAM_LIMIT - 1);
                left -= n;
            }
        }
        self.end_sp = (bank | offset) as u32;
        self.end_ram = dram as u32;
        self.remaining = ((skip as u32) << 20) | 0xff8;
    }
}

fn command(flags: &mut u32, bit: u32, pair: u32) {
    match pair & 3 {
        1 => *flags &= !(1 << bit),
        2 => *flags |= 1 << bit,
        _ => {}
    }
}
