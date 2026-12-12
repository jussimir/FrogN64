//! Portable, allocation-free N64 interpreter. The caller supplies RAM and cartridge I/O.
#![no_std]
#![forbid(unsafe_code)]

mod boot;
mod bus;
mod cart;
mod cpu;
mod fpu;
mod si;
mod sp;
mod tlb;
mod video;

pub use boot::{BootMode, Cic};
use bus::Bus;
pub use cart::{Format, Header, Source};
pub use cpu::Cpu;
pub use video::Frame;

pub const RAM_SIZE: usize = 4 * 1024 * 1024;
pub const EXPANDED_RAM_SIZE: usize = 2 * RAM_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    BadMagic,
    ShortRom,
    BadEntry(u32),
    MissingIpl3,
    BadRamSize,
    Io,
    Alignment(u32),
    Unmapped(u32),
    TlbMiss(u32),
    TlbInvalid(u32),
    TlbModified(u32),
    BadPageMask(u32),
    ReadOnly(u32),
    Unsupported(u32),
    RspStart(u32),
    Overflow,
    Break,
    Syscall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    pub pc: u32,
    pub delay_slot: bool,
    pub fault: Fault,
}

pub struct Machine<'a, S> {
    cpu: Cpu,
    bus: Bus<'a, S>,
    mode: BootMode,
    ipl3_crc32: u32,
}

impl<'a, S: Source> Machine<'a, S> {
    pub fn header(&self) -> Header {
        self.bus.cart.header
    }
    pub fn cpu(&self) -> &Cpu {
        &self.cpu
    }
    pub fn ram(&self) -> &[u8] {
        self.bus.ram
    }
    pub fn frame(&self) -> Option<Frame<'_>> {
        self.bus.video.frame(self.bus.ram)
    }

    /// Set port 1 for the next SI poll. Buttons use N64 bit order (A = 0x8000,
    /// D-right = 0x0100). Stick values are signed with positive Y pointing up.
    pub fn set_controller(&mut self, buttons: u16, x: i8, y: i8) {
        let [hi, lo] = buttons.to_be_bytes();
        self.bus.serial.pad = [hi, lo, x as u8, y as u8];
    }

    /// Advance at most this many instructions, even if guest code never yields.
    pub fn run(&mut self, budget: u32) -> Result<(), Stop> {
        for _ in 0..budget {
            self.cpu.step(&mut self.bus).map_err(|fault| Stop {
                pc: self.cpu.pc(),
                delay_slot: self.cpu.in_delay_slot(),
                fault,
            })?;
        }
        Ok(())
    }
}
