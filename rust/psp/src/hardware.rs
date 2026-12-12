// SPDX-License-Identifier: GPL-2.0-or-later
//! The same binary runs from the memory stick or PSPLink's isolated host0 folder.
#[path = "../../diagnostic/checks.rs"]
mod checks;

use crate::{
    screen::*,
    storage::{DEMO, Rom},
};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use frogn64_core::{BootMode, EXPANDED_RAM_SIZE, Machine, RAM_SIZE};
use psp::{io, sys};

const OUTPUT: &str = "frog-test.txt";
const PROBE: &str = "Tests/Hardware.z64";
pub const BUILD: &str = match option_env!("FROGN64_BUILD") {
    Some(id) => id,
    None => "development",
};

/// Microsecond timer. Subtractions wrap, so the PSP uptime does not affect a short run.
pub(crate) fn now() -> u32 {
    // SAFETY: the syscall takes no arguments and returns a scalar.
    unsafe { sys::sceKernelGetSystemTimeLow() }
}

pub fn allocate(size: usize) -> Result<Vec<u8>, String> {
    let mut ram = Vec::new();
    ram.try_reserve_exact(size)
        .map_err(|_| String::from("Not enough free memory."))?;
    ram.resize(size, 0);
    Ok(ram)
}

fn memory(log: &mut String, label: &str) {
    // SAFETY: both queries return byte counts and take no pointers.
    let (free, largest) = unsafe {
        (
            sys::sceKernelTotalFreeMemSize(),
            sys::sceKernelMaxFreeMemSize(),
        )
    };
    let _ = writeln!(
        log,
        "{label}_free_bytes={free}\n{label}_largest_block={largest}"
    );
}

#[derive(Default)]
struct Timing {
    cpu_us: u32,
    video_us: u32,
    wait_us: u32,
    slowest_us: u32,
}

fn test(screen: &mut Screen, mib: usize, log: &mut String) -> Result<Timing, String> {
    screen.page("Hardware test", "Please wait");
    screen.frog(&format!("Testing {mib} MiB"), "IPL3 / COP1 / TLB / RSP HLE");
    screen.present();
    let _ = writeln!(log, "\n[ram_{mib}_mib]");
    memory(log, "before");
    let mut ram = allocate(if mib == 4 {
        RAM_SIZE
    } else {
        EXPANDED_RAM_SIZE
    })?;
    memory(log, "running");
    {
        let rom = Rom::open(PROBE).map_err(|e| format!("Hardware.z64  {e:?}"))?;
        let mut guest = Machine::boot_with_mode(rom, &mut ram, BootMode::Ipl3)
            .map_err(|e| format!("IPL3  {e:X?}"))?;
        let _ = writeln!(log, "ipl3_crc32={:08x}", guest.ipl3_crc32());
        guest
            .run(256)
            .map_err(|s| format!("Probe PC {:08X}  {:X?}", s.pc, s.fault))?;
        let _ = writeln!(
            log,
            "probe_pc={:08x}\nprobe_s0_s7={:x?}",
            guest.cpu().pc(),
            &guest.cpu().registers()[16..24]
        );
        checks::probe(&guest)?;
        let _ = writeln!(log, "ipl3_pi_cop1_sp_tlb=PASS");
        let _ = writeln!(log, "rsp_mix=PASS\nrsp_display_list=PASS\nsp_dp_irq=PASS");
    }
    let start = now();
    let rom = Rom::open(DEMO).map_err(|e| format!("Frog Pond.z64  {e:?}"))?;
    let mut guest = Machine::boot(rom, &mut ram).map_err(|e| format!("Direct boot  {e:X?}"))?;
    let _ = writeln!(log, "pond_boot_us={}", now().wrapping_sub(start));
    let mut time = Timing::default();
    for step in 0..checks::FRAMES {
        guest.set_controller(checks::buttons(step), 0, 0);
        let cpu = now();
        guest
            .run(checks::BATCH)
            .map_err(|s| format!("Pond PC {:08X}  {:X?}", s.pc, s.fault))?;
        let elapsed = now().wrapping_sub(cpu);
        time.cpu_us += elapsed;
        let frame = guest.frame().ok_or("No VI image")?;
        // Keep verification overhead outside the CPU and video measurements.
        if let Some(expected) = checks::reference(step) {
            let hash = checks::fingerprint(frame)?;
            let _ = writeln!(log, "frame_{step}={hash:08x}");
            if hash != expected {
                return Err(format!("Frame {step}  {hash:08X} != {expected:08X}"));
            }
        }
        let video = now();
        screen.video(frame, false);
        let draw = now().wrapping_sub(video);
        time.video_us += draw;
        time.slowest_us = time.slowest_us.max(elapsed + draw);
        let swap = now();
        screen.present();
        time.wait_us += now().wrapping_sub(swap);
    }
    let _ = writeln!(
        log,
        "updates={}\nretired={}\ncpu_us={}\nvideo_us={}\nwait_us={}\nmax_cpu_plus_video_us={}",
        checks::FRAMES,
        guest.cpu().retired(),
        time.cpu_us,
        time.video_us,
        time.wait_us,
        time.slowest_us
    );
    Ok(time)
}

pub fn run(screen: &mut Screen) {
    let clock = psp::power::get_clock();
    // SAFETY: read-only firmware version query with no arguments.
    let firmware = unsafe { sys::sceKernelDevkitVersion() };
    let mut log = format!(
        "FrogN64 Rust {}\nbuild={BUILD}\nfirmware={firmware:08x}\ncpu_mhz={}\nbus_mhz={}\n",
        env!("CARGO_PKG_VERSION"),
        clock.cpu_mhz,
        clock.bus_mhz
    );
    let rows = [4, 8].map(|mib| {
        // Commit a bounded progress marker before each phase, never a PASS in advance.
        let _ = io::write_bytes(
            OUTPUT,
            format!("{log}testing_mib={mib}\nresult=RUNNING\n").as_bytes(),
        );
        let result = test(screen, mib, &mut log);
        match &result {
            Ok(_) => {
                let _ = writeln!(log, "ram_{mib}=PASS");
            }
            Err(e) => {
                let _ = writeln!(log, "ram_{mib}=FAIL\nerror={e}");
            }
        }
        memory(&mut log, "after");
        (mib, result)
    });
    let ok = rows.iter().all(|(_, result)| result.is_ok());
    let result = if ok { "PASS" } else { "FAIL" };
    let _ = writeln!(log, "\nresult={result}");
    let saved = io::write_bytes(OUTPUT, log.as_bytes()).is_ok();
    screen.page("Hardware test", "O Back");
    screen.text(
        18,
        43,
        if ok {
            "Core checks passed"
        } else {
            "Core check failed"
        },
        SELECTED,
        444,
    );
    screen.text(
        18,
        67,
        "IPL3 / PI   COP1   SP DMA   TLB   RSP HLE   SI   VI",
        INFO,
        444,
    );
    screen.rect(18, 81, 444, 1, PANEL);
    screen.text(18, 101, "RDRAM", HELP, 70);
    screen.text(93, 101, "Status", HELP, 80);
    screen.text(180, 101, "CPU / update", HELP, 135);
    screen.text(320, 101, "Video / update", HELP, 142);
    for (i, (mib, row)) in rows.iter().enumerate() {
        let y = 125 + i * 21;
        screen.text(18, y, &format!("{mib} MiB"), SELECTED, 70);
        match row {
            Ok(t) => {
                screen.text(93, y, "PASS", SELECTED, 80);
                for (x, total) in [(180, t.cpu_us), (320, t.video_us)] {
                    screen.text(
                        x,
                        y,
                        &format!("{} us", total / checks::FRAMES),
                        SELECTED,
                        135,
                    );
                }
            }
            Err(e) => {
                screen.text(93, y, "FAIL", SELECTED, 80);
                screen.text(180, y, e, SELECTED, 282);
            }
        }
    }
    screen.rect(18, 163, 444, 1, PANEL);
    screen.text(
        18,
        186,
        &format!(
            "{} MHz   32 updates per test    Build {}",
            clock.cpu_mhz,
            &BUILD[..8]
        ),
        INFO,
        444,
    );
    screen.text(
        18,
        210,
        if saved {
            "Report saved to frog-test.txt"
        } else {
            "Report not saved. Check the memory stick."
        },
        SELECTED,
        444,
    );
    screen.text(
        18,
        232,
        "Use Frog Pond to test the D-pad and SELECT.",
        HELP,
        444,
    );
    screen.present();
}
