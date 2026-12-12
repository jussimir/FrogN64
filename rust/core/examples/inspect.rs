//! Run the same interpreter headlessly. No window, firmware or PSP SDK needed.
use frogn64_core::{BootMode, EXPANDED_RAM_SIZE, Fault, Machine, Source};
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
    const USAGE: &str = "Uso: inspect [--direct|--ipl3] <arquivo.z64> [instruções]";
    let mut args = env::args_os().skip(1);
    let first = args.next().ok_or(USAGE)?;
    let (mode, path) = match first.to_str() {
        Some("--ipl3") => (BootMode::Ipl3, args.next().ok_or(USAGE)?),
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
        .unwrap_or(1_000_000);
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let size = u32::try_from(file.metadata().map_err(|e| e.to_string())?.len())
        .map_err(|_| "Arquivo grande demais")?;
    let mut ram = vec![0; EXPANDED_RAM_SIZE];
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
    let result = m.run(limit);
    println!("{} instruções  PC {:08X}", m.cpu().retired(), m.cpu().pc());
    if let Some(frame) = m.frame() {
        println!("VI {}x{}", frame.width(), frame.height());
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
