// SPDX-License-Identifier: GPL-2.0-or-later
//! A bounded cartridge boot probe. Never derive a gameplay rate from CPU batches or VI scans.
#[path = "../../diagnostic/dam.rs"]
mod dam;
use crate::{
    hardware::{BUILD, allocate, now},
    storage::Rom,
};
use alloc::{format, string::String};
use core::fmt::Write;
use frogn64_core::{BootMode, Fault, Machine};
use psp::{io, sys::IoOpenFlags};

const CONFIG: &str = "frog-bench.cfg";
const REPORT: &str = "frog-bench.txt";
const ROM: &str = "Roms/benchmark.z64";

pub fn requested() -> bool {
    io::stat(CONFIG).is_ok()
}

pub fn run() {
    let mut log = format!(
        "build={BUILD}\ncpu_mhz={}\n",
        psp::power::get_clock().cpu_mhz
    );
    let result = match probe(&mut log) {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(log, "error={error}");
            "ERROR"
        }
    };
    let _ = writeln!(log, "result={result}");
    let _ = io::write_bytes(REPORT, log.as_bytes());
}

fn probe(log: &mut String) -> Result<&'static str, String> {
    let mut bytes = [0u8; 64];
    let n = io::File::open(CONFIG, IoOpenFlags::RD_ONLY)
        .and_then(|file| file.read_all(&mut bytes))
        .map_err(|_| "Config read failed")?;
    let mut args = core::str::from_utf8(&bytes[..n])
        .map_err(|_| "Invalid config")?
        .split_ascii_whitespace();
    let name = args.next().ok_or("Missing mode")?;
    let mode = match name {
        "ipl3" => BootMode::Ipl3,
        "direct" => BootMode::Direct,
        _ => return Err("Invalid mode".into()),
    };
    let mib = match args.next() {
        Some("4") => 4,
        Some("8") => 8,
        _ => return Err("Invalid memory size".into()),
    };
    let limit = args
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| (1..=2_000_000_000).contains(n))
        .ok_or("Invalid instruction limit")?;
    let execution = args.next().unwrap_or("batch");
    let script = args.next().unwrap_or("none");
    if !matches!(script, "none" | "dam") {
        return Err("Invalid controller script".into());
    }
    if !matches!(execution, "scalar" | "batch") || n == bytes.len() || args.next().is_some() {
        return Err("Invalid config length".into());
    }
    let _ = writeln!(log, "mode={name}\nram_mib={mib}\nlimit={limit}");
    let _ = writeln!(log, "execution={execution}\ninput={script}");
    io::write_bytes(REPORT, format!("{log}result=RUNNING\n").as_bytes())
        .map_err(|_| "Report write failed")?;
    let mut ram = allocate(mib * 1024 * 1024)?;
    let start = now();
    let cart = Rom::open(ROM).map_err(|e| format!("ROM {e:?}"))?;
    let mut m =
        Machine::boot_with_mode(cart, &mut ram, mode).map_err(|e| format!("Boot {e:X?}"))?;
    let boot_us = now().wrapping_sub(start);
    // Long traces can exceed the 32-bit microsecond clock's wrap interval.
    let start = psp::time::Instant::now();
    let mut checkpoint = 100_000_000;
    let mut overhead_us = 0u64;
    let stop = loop {
        let before = m.cpu().retired();
        let remaining = limit - before as u32;
        if remaining == 0 {
            break None;
        }
        // A guest exception can consume a step without retiring the instruction.
        let chunk = if script == "dam" {
            m.set_controller(dam::buttons(m.vi_fields()), 0, 0);
            if before >= checkpoint {
                let io_start = psp::time::Instant::now();
                let progress = format!(
                    "{log}retired={before}\nvi_fields={}\nresult=RUNNING\n",
                    m.vi_fields()
                );
                let _ = io::write_bytes(REPORT, progress.as_bytes());
                overhead_us += io_start.elapsed().as_micros() as u64;
                checkpoint += 100_000_000;
            }
            remaining.min(dam::SLICE)
        } else {
            remaining.min(65_536)
        };
        let result = if execution == "scalar" {
            m.run_scalar(chunk)
        } else {
            m.run(chunk)
        };
        if let Err(stop) = result {
            break Some(stop);
        }
        if m.cpu().retired() == before {
            return Err("Repeated exception without forward progress".into());
        }
    };
    let elapsed_us = (start.elapsed().as_micros() as u64).saturating_sub(overhead_us);
    let hash = m.ram().iter().fold(0x811c_9dc5u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(0x0100_0193)
    });
    let _ = writeln!(
        log,
        "ram_fnv1a={hash:08x}\nidle_batched={}",
        m.cpu().idle_instructions()
    );
    let _ = writeln!(
        log,
        "boot_us={boot_us}\nelapsed_us={elapsed_us}\nretired={}\npc={:08X}\nvi_fields={}",
        m.cpu().retired(),
        m.cpu().pc(),
        m.vi_fields()
    );
    let rsp = m.rsp_stats();
    let _ = writeln!(
        log,
        "rsp_audio_tasks={}\nrsp_audio_commands={}\nrsp_graphics_tasks={}\nrsp_triangles={}\ndp_syncs={}",
        rsp.audio_tasks, rsp.audio_commands, rsp.graphics_tasks, rsp.triangles, rsp.dp_syncs
    );
    if let Some(frame) = m.frame() {
        let _ = writeln!(log, "video={}x{}", frame.width(), frame.height());
        // Scan the final buffer outside the measured interval. A VI mode can be
        // configured long before the game draws anything.
        let mut lit = 0;
        let mut checksum = 0x811c_9dc5u32;
        let mut rgba = allocate(frame.width() * frame.height() * 4)?;
        for y in 0..frame.height() {
            for x in 0..frame.width() {
                let pixel = frame.pixel(x, y).unwrap_or(0);
                let offset = (y * frame.width() + x) * 4;
                rgba[offset..offset + 4].copy_from_slice(&pixel.to_le_bytes());
                for byte in pixel.to_le_bytes() {
                    checksum = (checksum ^ u32::from(byte)).wrapping_mul(0x0100_0193);
                }
                if pixel & 0x00ff_ffff != 0 {
                    lit += 1;
                }
            }
        }
        io::write_bytes("frog-frame.rgba", &rgba).map_err(|_| "Frame write failed")?;
        let _ = writeln!(log, "non_black_pixels={lit}\nframe_fnv1a={checksum:08x}");
    } else {
        let _ = writeln!(log, "video=none");
    }
    if let Some(stop) = stop {
        if matches!(
            stop.fault,
            Fault::RspStart(_)
                | Fault::RspCommand(_)
                | Fault::RspMicrocode(_)
                | Fault::RspBounds(_)
        ) {
            let (task, len) = m.rsp_task_header();
            let _ = writeln!(log, "rsp_task_type={task}\nrsp_data_bytes={len}");
        }
        let _ = writeln!(
            log,
            "fault={:X?}\ndelay_slot={}",
            stop.fault, stop.delay_slot
        );
        Ok("STOP")
    } else {
        Ok("LIMIT")
    }
}
