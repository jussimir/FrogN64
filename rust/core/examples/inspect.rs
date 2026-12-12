//! Run the same interpreter headlessly. No window, firmware or PSP SDK needed.
#[path = "../../diagnostic/dam.rs"]
mod dam;
use frogn64_core::{BootMode, EXPANDED_RAM_SIZE, Fault, Machine, RAM_SIZE, Source};
use std::{
    env,
    fs::File,
    io::{Read, Seek, SeekFrom},
    process::ExitCode,
};

struct Cart {
    file: File,
    size: u32,
}

impl Source for Cart {
    fn size(&self) -> u32 {
        self.size
    }

    fn read_at(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), Fault> {
        self.file
            .seek(SeekFrom::Start(offset.into()))
            .and_then(|_| self.file.read_exact(dst))
            .map_err(|_| Fault::Io)
    }
}

fn run() -> Result<(), String> {
    const USAGE: &str = "Uso: inspect [--direct|--ipl3|--dam] <arquivo.z64> [instruções]";
    let mut args = env::args_os().skip(1);
    let first = args.next().ok_or(USAGE)?;
    let scripted = first == "--dam";
    let (mode, path) = match first.to_str() {
        Some("--ipl3" | "--dam") => (BootMode::Ipl3, args.next().ok_or(USAGE)?),
        Some("--direct") => (BootMode::Direct, args.next().ok_or(USAGE)?),
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some(flag) if flag.starts_with("--") => return Err(USAGE.into()),
        _ => (BootMode::Direct, first),
    };
    let limit = args
        .next()
        .map(|n| n.to_string_lossy().parse::<u32>())
        .transpose()
        .map_err(|_| "Limite de instruções inválido")?
        .unwrap_or(if scripted { 1_960_000_000 } else { 1_000_000 });
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let size = u32::try_from(file.metadata().map_err(|e| e.to_string())?.len())
        .map_err(|_| "Arquivo grande demais")?;
    let mut ram = vec![
        0;
        if scripted {
            RAM_SIZE
        } else {
            EXPANDED_RAM_SIZE
        }
    ];
    let mut m = Machine::boot_with_mode(Cart { file, size }, &mut ram, mode)
        .map_err(|e| format!("Falha na abertura ({e:X?})"))?;
    let header = m.header();
    println!(
        "{:?}  {:?}  entrada {:08X}",
        String::from_utf8_lossy(&header.name).trim(),
        header.format,
        header.entry
    );
    println!(
        "{:?}  PC inicial {:08X}  IPL3 CRC32 {:08X}  CIC {:?}",
        m.boot_mode(),
        m.cpu().pc(),
        m.ipl3_crc32(),
        m.cic(),
    );
    let result = if scripted {
        loop {
            let before = m.cpu().retired();
            if before == u64::from(limit) {
                break Ok(());
            }
            m.set_controller(dam::buttons(m.vi_fields()), 0, 0);
            if let Err(stop) = m.run(dam::SLICE.min(limit - before as u32)) {
                break Err(stop);
            }
            if before == m.cpu().retired() {
                return Err("CPU sem progresso".into());
            }
        }
    } else {
        m.run(limit)
    };
    println!("{} instruções  PC {:08X}", m.cpu().retired(), m.cpu().pc());
    println!("{} campos VI  {:?}", m.vi_fields(), m.rsp_stats());
    if let Some(frame) = m.frame() {
        println!("VI {}x{}", frame.width(), frame.height());
        let mut hash = 0x811c_9dc5u32;
        for y in 0..frame.height() {
            for x in 0..frame.width() {
                for byte in frame.pixel(x, y).unwrap().to_le_bytes() {
                    hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
                }
            }
        }
        println!("frame_fnv1a={hash:08x}");
    } else {
        println!("VI sem imagem");
    }
    result.map_err(|stop| {
        format!(
            "{:X?}{}",
            stop.fault,
            if stop.delay_slot {
                " em delay slot"
            } else {
                ""
            }
        )
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
