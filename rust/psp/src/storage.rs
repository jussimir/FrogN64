// SPDX-License-Identifier: GPL-2.0-or-later
use alloc::{format, string::String, vec::Vec};
use frogn64_core::{Fault, Source};
use psp::{
    io::{self, File},
    sys::{IoOpenFlags, IoWhence},
};

pub const DEMO: &str = "Roms/Frog Pond.z64";
const RECENT: &str = "frog-rust-recent.txt";
const PAGE: usize = 4096;

pub struct Rom {
    file: File,
    len: u32,
    cached: Option<u32>,
    page: [u8; PAGE],
}

impl Rom {
    pub fn open(path: &str) -> Result<Self, Fault> {
        let file = File::open(path, IoOpenFlags::RD_ONLY).map_err(|_| Fault::Io)?;
        let len =
            u32::try_from(file.size().map_err(|_| Fault::Io)?).map_err(|_| Fault::ShortRom)?;
        Ok(Self {
            file,
            len,
            cached: None,
            page: [0; PAGE],
        })
    }

    fn read(file: &File, offset: u32, dst: &mut [u8]) -> Result<(), Fault> {
        file.seek(offset as i64, IoWhence::Set)
            .map_err(|_| Fault::Io)?;
        if file.read_all(dst).map_err(|_| Fault::Io)? != dst.len() {
            return Err(Fault::ShortRom);
        }
        Ok(())
    }
}

impl Source for Rom {
    fn size(&self) -> u32 {
        self.len
    }

    fn read_at(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), Fault> {
        let start = offset as usize % PAGE;
        if dst.len() >= PAGE || start + dst.len() > PAGE {
            return Self::read(&self.file, offset, dst);
        }
        let base = offset - start as u32;
        let len = PAGE.min(self.len.checked_sub(base).ok_or(Fault::ShortRom)? as usize);
        if start + dst.len() > len {
            return Err(Fault::ShortRom);
        }
        if self.cached != Some(base) {
            self.cached = None;
            Self::read(&self.file, base, &mut self.page[..len])?;
            self.cached = Some(base);
        }
        dst.copy_from_slice(&self.page[start..start + dst.len()]);
        Ok(())
    }
}

pub fn recent() -> Vec<String> {
    let mut buf = [0; 2560];
    let n = File::open(RECENT, IoOpenFlags::RD_ONLY)
        .and_then(|f| f.read_all(&mut buf))
        .unwrap_or(0);
    core::str::from_utf8(&buf[..n])
        .unwrap_or("")
        .lines()
        .filter(|p| !p.is_empty() && p.len() < 256 && !p.contains('\0') && is_rom(p))
        .take(10)
        .map(String::from)
        .collect()
}

pub fn remember(list: &mut Vec<String>, path: &str) {
    if list.first().is_some_and(|s| s == path) || path.contains(['\n', '\r']) {
        return;
    }
    list.retain(|s| s != path);
    list.insert(0, path.into());
    list.truncate(10);
    const TEMP: &str = "frog-rust-recent.tmp";
    if io::write_bytes(TEMP, list.join("\n").as_bytes()).is_ok() {
        let _ = io::rename(TEMP, RECENT);
    }
}

fn is_rom(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["z64", "v64", "n64", "bin", "rom", "usa", "pal", "jap"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

pub struct Browser {
    pub path: String,
    pub names: [Vec<String>; 2],
    pub selected: [usize; 2],
    pub column: usize,
    pub warning: &'static str,
}

impl Browser {
    pub fn new() -> Self {
        Self {
            path: "Roms".into(),
            names: [Vec::new(), Vec::new()],
            selected: [0; 2],
            column: 0,
            warning: "",
        }
    }

    pub fn scan(&mut self, path: String) {
        self.names = [Vec::new(), Vec::new()];
        self.selected = [0; 2];
        self.column = 0;
        self.warning = "";
        self.path = path;
        self.names[1].push("..".into());
        let Ok(entries) = io::read_dir(&self.path) else {
            self.warning = "Cannot open folder.";
            self.column = 1;
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                self.warning = "Read error.";
                break;
            };
            let Ok(name) = core::str::from_utf8(entry.name()) else {
                continue;
            };
            if name.starts_with('.') || self.path.len() + 1 + name.len() >= 256 {
                continue;
            }
            let col = usize::from(entry.is_dir());
            if col == 0 && !is_rom(name) {
                continue;
            }
            if self.names[col].len() >= 2048 {
                self.warning = "Showing the first 2048 entries.";
                continue;
            }
            self.names[col].push(name.into());
        }
        self.names[0].sort_unstable();
        self.names[1][1..].sort_unstable();
        if self.names[0].is_empty() {
            self.column = 1;
        }
    }

    pub fn parent(&self) -> Option<String> {
        if self.path == "ms0:/" {
            return None;
        }
        if let Some((parent, _)) = self.path.rsplit_once('/') {
            return Some(if parent.ends_with(':') {
                format!("{parent}/")
            } else {
                parent.into()
            });
        }
        None
    }

    pub fn selected_path(&self) -> Option<String> {
        let name = self.names[self.column].get(self.selected[self.column])?;
        if name == ".." {
            self.parent()
        } else {
            Some(format!("{}/{}", self.path.trim_end_matches('/'), name))
        }
    }
}
