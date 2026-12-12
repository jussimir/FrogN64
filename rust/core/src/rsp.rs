//! Synchronous libultra task dispatch. All addresses are interpreted in the
//! guest; the core never casts guest bytes to native pointers or OSTask structs.
//! https://ultra64.ca/files/documentation/online-manuals/functions_reference_manual_2.0i/os/OSTask.html
use crate::{
    Fault,
    rdp::{MAX_EDGE_WORDS, Rdp, edge_words},
    rsp_audio, rsp_gfx,
};

pub(crate) const DP_START: u32 = 0x0410_0000;
const DP_END: u32 = DP_START + 4;
const DP_CURRENT: u32 = DP_START + 8;
const DP_STATUS: u32 = DP_START + 12;
pub(crate) const DP_LAST: u32 = DP_START + 28;
const FREEZE: u32 = 2;
const MI_DP: u32 = 1 << 5;
const GFX: u32 = 1;
const AUDIO: u32 = 2;
const TASK: usize = 0xfc0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RspStats {
    pub audio_tasks: u32,
    pub audio_commands: u64,
    pub graphics_tasks: u32,
    pub triangles: u32,
    pub dp_syncs: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GraphicsKind {
    Fast3D,
    GoldenEye,
    F3dex,
    F3dex2,
}

#[derive(Default)]
pub(crate) struct Processor {
    dp: Rdp,
    stats: RspStats,
    pending: bool,
    start: u32,
    end: u32,
    current: u32,
    status: u32,
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
}

// Some loaders leave pointers to boot code in KSEG0/1. DMA uses physical RAM.
fn region(ram: &[u8], addr: u32, bytes: usize) -> Result<usize, Fault> {
    let base = if addr >> 30 == 2 {
        addr & 0x1fff_ffff
    } else {
        addr
    } as usize;
    if base > ram.len() || bytes > ram.len() - base {
        return Err(Fault::RspBounds(addr));
    }
    Ok(base)
}

fn graphics_kind(data: &[u8]) -> Result<GraphicsKind, Fault> {
    let has = |tag: &[u8]| data.windows(tag.len()).any(|bytes| bytes == tag);
    if has(b"RSP SW Version: 2.0G") {
        return Ok(GraphicsKind::GoldenEye);
    }
    if has(b"F3DEX2") || has(b"F3DEX") && (has(b"fifo 2.") || has(b"xbus 2.")) {
        return Ok(GraphicsKind::F3dex2);
    }
    if has(b"F3DEX") || has(b"F3DLX") {
        return Ok(GraphicsKind::F3dex);
    }
    if has(b"RSP SW Version: 2.0") || has(b"Fast3D") || has(b"F3D ") {
        return Ok(GraphicsKind::Fast3D);
    }
    Err(Fault::RspMicrocode(word(data, 0)))
}

impl Processor {
    pub fn stats(&self) -> RspStats {
        RspStats {
            triangles: self.dp.triangles,
            ..self.stats
        }
    }

    pub fn waiting(&self) -> bool {
        self.pending
    }

    pub fn ready(&self) -> bool {
        self.pending && self.status & FREEZE == 0
    }

    pub fn halt(&mut self) {
        self.pending = false;
    }

    /// Returns true only when the task ran to completion. A frozen DP holds
    /// a graphics submission until CLR_FREEZE, independent of audio tasks.
    pub fn start(
        &mut self,
        pc: u32,
        dmem: &mut [u8],
        ram: &mut [u8],
        interrupts: &mut u32,
    ) -> Result<bool, Fault> {
        let field = |i: usize| word(dmem, TASK + 4 * i);
        let kind = field(0);
        if pc != 0 || !matches!(kind, AUDIO | GFX) || !(1..=4096).contains(&field(3)) {
            return Err(Fault::RspStart(pc));
        }
        if kind == GFX && self.status & FREEZE != 0 {
            self.pending = true;
            return Ok(false);
        }
        let bytes = field(13) as usize;
        if bytes == 0 || bytes & 7 != 0 || field(12) & 7 != 0 {
            return Err(Fault::RspBounds(field(12)));
        }
        let list = region(ram, field(12), bytes)?;
        let size = field(7) as usize;
        if !(4..=4096).contains(&size) {
            return Err(Fault::RspBounds(field(6)));
        }
        let data = region(ram, field(6), size)?;
        if kind == AUDIO {
            rsp_audio::run(ram, dmem, list, bytes, data, size)?;
            self.stats.audio_tasks = self.stats.audio_tasks.wrapping_add(1);
            self.stats.audio_commands = self.stats.audio_commands.wrapping_add((bytes / 8) as u64);
        } else {
            let version = graphics_kind(&ram[data..data + size])?;
            self.dp.full_sync = false;
            rsp_gfx::run(ram, list, bytes, version, &mut self.dp)?;
            self.stats.graphics_tasks = self.stats.graphics_tasks.wrapping_add(1);
            self.sync(interrupts);
        }
        self.pending = false;
        Ok(true)
    }

    fn sync(&mut self, interrupts: &mut u32) {
        if self.dp.full_sync {
            *interrupts |= MI_DP;
            self.stats.dp_syncs = self.stats.dp_syncs.wrapping_add(1);
            self.dp.full_sync = false;
        }
    }

    pub fn read(&self, addr: u32) -> u32 {
        match addr {
            DP_START => self.start,
            DP_END => self.end,
            DP_CURRENT => self.current,
            DP_STATUS => self.status | 0x80, // CBUF_READY
            _ => 0,                          // no asynchronous RDP pipeline or event counters
        }
    }

    pub fn write(
        &mut self,
        addr: u32,
        value: u32,
        sp: &[u8],
        ram: &mut [u8],
        interrupts: &mut u32,
    ) -> Result<(), Fault> {
        match addr {
            DP_START => {
                if self.status & 0x400 == 0 {
                    self.start = value & 0xff_fff8;
                    self.status |= 0x400;
                }
                return Ok(());
            }
            DP_END => {
                self.end = value & 0xff_fff8;
                if self.status & 0x400 != 0 {
                    self.current = self.start;
                    self.status &= !0x400;
                }
            }
            DP_STATUS => {
                for i in 0..3 {
                    match (value >> (i * 2)) & 3 {
                        1 => self.status &= !(1 << i),
                        2 => self.status |= 1 << i,
                        _ => {}
                    }
                }
            }
            _ => return Ok(()),
        }
        if self.status & FREEZE != 0 {
            return Ok(());
        }
        // A raw DP list is distinct from a GBI display list. Texture
        // rectangles carry their two extra words inline on the DP bus.
        while self.current < self.end {
            let at = self.current as usize;
            let xbus = self.status & 1 != 0;
            let src = if xbus { &sp[..4096] } else { &*ram };
            let pair = |delta| -> Result<(u32, u32), Fault> {
                let i = if xbus {
                    (at + delta) & 0xfff
                } else {
                    at + delta
                };
                if i + 8 > src.len() || at + delta + 8 > self.end as usize {
                    return Err(Fault::RspBounds(self.current));
                }
                Ok((word(src, i), word(src, i + 4)))
            };
            let (w0, w1) = pair(0)?;
            let w0 = w0 | 0xc000_0000;
            if matches!(w0 >> 24, 0xc8..=0xcf) {
                let mut buffer = [0; MAX_EDGE_WORDS];
                let packet = &mut buffer[..edge_words(w0)];
                packet[0] = w0;
                packet[1] = w1;
                for i in (2..packet.len()).step_by(2) {
                    (packet[i], packet[i + 1]) = pair(i * 4)?;
                }
                self.dp.edge_triangle(ram, packet)?;
                self.current += packet.len() as u32 * 4;
                continue;
            }
            let extra = if matches!(w0 >> 24, 0xe4 | 0xe5) {
                Some(pair(8)?)
            } else {
                None
            };
            self.dp.command(ram, w0, w1, extra)?;
            self.sync(interrupts);
            self.current += if extra.is_some() { 16 } else { 8 };
        }
        Ok(())
    }
}
