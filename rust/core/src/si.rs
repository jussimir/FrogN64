//! Synchronous SI transfers and PIF RAM. Port 1 has a pad without an accessory.
use crate::Fault;

pub(crate) const DRAM: u32 = 0x0480_0000;
pub(crate) const READ: u32 = 0x0480_0004;
pub(crate) const WRITE: u32 = 0x0480_0010;
pub(crate) const STATUS: u32 = 0x0480_0018;
pub(crate) const MI_INTERRUPT: u32 = 1 << 1;
pub(crate) const PIF: u32 = 0x1fc0_07c0;
pub(crate) const PIF_LAST: u32 = PIF + 60;
const CONTROL: usize = 63;
const FORMAT: u8 = 0x01;
const BOOT_DONE: u8 = 0x08;
const BOOT_REQUESTS: u8 = 0x30;
const BOOT_REPLY: u8 = 0x80;
const NO_RESPONSE: u8 = 0x80;
const ERROR: u8 = 0x40;

#[derive(Clone, Copy)]
struct Packet {
    offset: usize,
    tx: usize,
    rx: usize,
}

pub(crate) struct Serial {
    pub dram: u32,
    pub pad: [u8; 4],
    data: [u8; 64],
    // Four controller ports and the cartridge. Layout persists between SI reads.
    slots: [Option<Packet>; 5],
}

impl Serial {
    pub fn new() -> Self {
        Self {
            dram: 0,
            pad: [0; 4],
            data: [0; 64],
            slots: [None; 5],
        }
    }

    // The bus checks word alignment and limits these accesses to PIF RAM.
    // Direct reads inspect the same buffer used by SI without polling pads.
    pub fn read_pif(&self, address: u32) -> u32 {
        let start = (address - PIF) as usize;
        u32::from_be_bytes(self.data[start..start + 4].try_into().unwrap())
    }

    pub fn write_pif(&mut self, address: u32, value: u32, interrupts: &mut u32) {
        let start = (address - PIF) as usize;
        self.data[start..start + 4].copy_from_slice(&value.to_be_bytes());
        if address == PIF_LAST {
            self.control();
        }
        // Like a 64-byte DMA, a PIF word write finishes synchronously here.
        *interrupts |= MI_INTERRUPT;
    }

    // Shared by Wr4B and Wr64B. Approximate the boot handshake without PIF
    // firmware, following Mupen64Plus 2.6.0 process_pif_ram (device/pif/pif.c).
    fn control(&mut self) {
        let flags = self.data[CONTROL];
        if flags & FORMAT != 0 {
            self.configure();
        }
        self.data[CONTROL] = if flags & BOOT_REQUESTS != 0 {
            BOOT_REPLY
        } else {
            flags & !(FORMAT | BOOT_DONE)
        };
    }

    pub fn dma(&mut self, register: u32, pif: u32, ram: &mut [u8]) -> Result<(), Fault> {
        if pif & 0x1fff_ffff != PIF {
            return Err(Fault::Unmapped(pif));
        }
        let start = self.dram as usize;
        let block = ram
            .get_mut(start..start + self.data.len())
            .ok_or(Fault::Unmapped(self.dram))?;
        if register == WRITE {
            self.data.copy_from_slice(block);
            self.control();
        } else {
            self.poll();
            block.copy_from_slice(&self.data);
        }
        Ok(())
    }

    // Only a format command changes channel boundaries. Never let a truncated
    // packet use byte 63 (PIF control) as a size, command or reply.
    fn configure(&mut self) {
        self.slots.fill(None);
        let mut pos = 0;
        for slot in &mut self.slots {
            while pos < CONTROL && self.data[pos] == 0xff {
                pos += 1;
            }
            if pos >= CONTROL || self.data[pos] == 0xfe {
                break;
            }
            if matches!(self.data[pos], 0 | 0xfd) {
                pos += 1;
                continue;
            }
            if pos + 1 >= CONTROL {
                break;
            }
            let tx = (self.data[pos] & 0x3f) as usize;
            let rx = (self.data[pos + 1] & 0x3f) as usize;
            let end = pos + 2 + tx + rx;
            if tx == 0 || end > CONTROL {
                self.data[pos + 1] = rx as u8 | ERROR;
                break;
            }
            *slot = Some(Packet {
                offset: pos,
                tx,
                rx,
            });
            pos = end;
        }
    }

    fn poll(&mut self) {
        for (channel, slot) in self.slots.iter().enumerate() {
            let Some(&Packet { offset, tx, rx }) = slot.as_ref() else {
                continue;
            };
            if self.data[offset] & 0xc0 != 0 {
                continue;
            } // Skip or reset channel.
            self.data[offset + 1] = rx as u8;
            let reply: &[u8] = match (channel, self.data[offset + 2]) {
                (0, 0x00 | 0xff) => &[0x05, 0, 0],
                (0, 0x01) => &self.pad,
                _ => {
                    self.data[offset + 1] |= NO_RESPONSE;
                    continue;
                }
            };
            if tx != 1 || rx != reply.len() {
                self.data[offset + 1] |= ERROR;
                continue;
            }
            let start = offset + 2 + tx;
            self.data[start..start + rx].copy_from_slice(reply);
        }
    }
}
