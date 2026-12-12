//! Cartridge reads stay bounded on a PSP even when the ROM exceeds available RAM.
use crate::Fault;

pub const PAYLOAD: u32 = 0x1000;

pub trait Source {
    fn size(&self) -> u32;
    /// Fill the entire buffer or return an error, including on a short read.
    fn read_at(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), Fault>;
}

impl Source for &[u8] {
    fn size(&self) -> u32 {
        u32::try_from(self.len()).unwrap_or(u32::MAX)
    }

    fn read_at(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), Fault> {
        let data = self
            .get(offset as usize..)
            .and_then(|s| s.get(..dst.len()))
            .ok_or(Fault::ShortRom)?;
        dst.copy_from_slice(data);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Format {
    Z64,
    V64,
    N64,
}

impl Format {
    fn normalize(self, data: &mut [u8]) {
        let unit = match self {
            Self::Z64 => return,
            Self::V64 => 2,
            Self::N64 => 4,
        };
        for chunk in data.chunks_exact_mut(unit) {
            chunk.reverse();
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Header {
    pub format: Format,
    pub entry: u32,
    pub name: [u8; 20],
    pub country: u8,
}

pub(crate) struct Cartridge<S> {
    pub header: Header,
    pub source: S,
}

impl<S: Source> Cartridge<S> {
    pub fn open(mut source: S) -> Result<Self, Fault> {
        if source.size() < PAYLOAD + 4 || !source.size().is_multiple_of(4) {
            return Err(Fault::ShortRom);
        }
        let mut raw = [0; 64];
        source.read_at(0, &mut raw)?;
        let format = match raw[..4] {
            [0x80, 0x37, 0x12, 0x40] => Format::Z64,
            [0x37, 0x80, 0x40, 0x12] => Format::V64,
            [0x40, 0x12, 0x37, 0x80] => Format::N64,
            _ => return Err(Fault::BadMagic),
        };
        format.normalize(&mut raw);
        let header = Header {
            format,
            entry: u32::from_be_bytes(raw[8..12].try_into().unwrap()),
            name: raw[32..52].try_into().unwrap(),
            country: raw[0x3e],
        };
        Ok(Self { source, header })
    }

    /// Normalize whole words even for byte/halfword reads and odd DMA lengths.
    pub fn read(&mut self, mut offset: u32, mut dst: &mut [u8]) -> Result<(), Fault> {
        if dst.len()
            > self
                .source
                .size()
                .checked_sub(offset)
                .ok_or(Fault::ShortRom)? as usize
        {
            return Err(Fault::ShortRom);
        }
        while !dst.is_empty() {
            let skip = (offset & 3) as usize;
            let len = if skip == 0 && dst.len() >= 4 {
                let n = dst.len() & !3;
                self.source.read_at(offset, &mut dst[..n])?;
                self.header.format.normalize(&mut dst[..n]);
                n
            } else {
                let mut word = [0; 4];
                self.source.read_at(offset & !3, &mut word)?;
                self.header.format.normalize(&mut word);
                let n = dst.len().min(4 - skip);
                dst[..n].copy_from_slice(&word[skip..skip + n]);
                n
            };
            offset += len as u32;
            dst = &mut dst[len..];
        }
        Ok(())
    }
}
