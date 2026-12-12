//! HLE for the original 16-command audio ABI. All samples, state records
//! and commands retain the guest's big-endian ordering.
//! ABI variants and command layouts were checked against the Mupen64Plus
//! RSP HLE reference at https://sources.debian.org/src/mupen64plus-rsp-hle/2.6.0-2/src/
use crate::Fault;
use core::ops::Range;

#[path = "rsp_dsp.rs"]
mod dsp;

const PCM: usize = 0x5c0;
const LUT: usize = 0xc0;
const LUT_END: usize = LUT + 64 * 8;
const BOOK: usize = 0x300;
const INIT: u32 = 1 << 16;
const AUX: u32 = 8 << 16;
type Result<T = ()> = core::result::Result<T, Fault>;

fn span(data: &[u8], at: usize, len: usize) -> Result<Range<usize>> {
    if at > data.len() || len > data.len() - at {
        return Err(Fault::RspBounds(at as u32));
    }
    Ok(at..at + len)
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
}

fn sample(data: &[u8], at: usize) -> i32 {
    i16::from_be_bytes([data[at], data[at + 1]]) as i32
}

fn store(data: &mut [u8], at: usize, value: i32) {
    let pcm = value.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    data[at..at + 2].copy_from_slice(&pcm.to_be_bytes());
}

fn buffer(value: u32) -> usize {
    PCM + usize::from(value as u16)
}

#[derive(Default)]
struct Task {
    goldeneye: bool,
    segments: [usize; 16],
    input: usize,
    output: usize,
    count: usize,
    book_len: usize,
    loop_at: usize,
    aux: [usize; 3],
    volume: [i16; 2],
    target: [i16; 2],
    rate: [i32; 2],
    levels: [i32; 2],
}

pub(crate) fn run(
    ram: &mut [u8],
    dmem: &mut [u8],
    list: usize,
    bytes: usize,
    ucode_data: usize,
    ucode_bytes: usize,
) -> Result {
    let header = &ram[span(ram, ucode_data, ucode_bytes)?];
    if header.len() < LUT_END || word(header, 0) != 1 || word(header, 0x30) != 0xf000_0f00 {
        return Err(Fault::RspMicrocode(ucode_data as u32));
    }
    if !matches!(word(header, 0x28), 0x1dc8_138c | 0x1e24_138c) {
        return Err(Fault::RspMicrocode(word(header, 0x28)));
    }
    let commands = span(ram, list, bytes)?;
    if !bytes.is_multiple_of(8) || dmem.len() != 4096 {
        return Err(Fault::RspBounds(list as u32));
    }
    // Use the task's own 64-phase filter coefficients.
    dmem[LUT..LUT_END].copy_from_slice(&header[LUT..LUT_END]);
    let mut task = Task {
        goldeneye: word(header, 0x28) == 0x1dc8_138c,
        input: PCM,
        output: PCM,
        aux: [PCM; 3],
        ..Task::default()
    };
    for pc in commands.step_by(8) {
        let (cmd, arg) = (word(ram, pc), word(ram, pc + 4));
        task.command(ram, dmem, cmd, arg)?;
    }
    Ok(())
}

impl Task {
    fn address(&self, value: u32) -> Result<usize> {
        let segment = ((value >> 24) & 0x3f) as usize;
        let base = self.segments.get(segment).ok_or(Fault::RspBounds(value))?;
        Ok(*base + (value & 0xff_ffff) as usize)
    }

    fn command(&mut self, ram: &mut [u8], mem: &mut [u8], cmd: u32, arg: u32) -> Result {
        let op = cmd >> 24;
        let (lo, hi) = (buffer(arg), buffer(arg >> 16));
        let size = usize::from(arg as u16);
        match op {
            0 => {}
            1 if cmd & 0x00fc_0000 == 0 => dsp::adpcm(self, mem, ram, cmd, self.address(arg)?)?,
            2 => {
                let block = span(mem, buffer(cmd), size.next_multiple_of(16))?;
                mem[block].fill(0);
            }
            3 => dsp::envelope(self, mem, ram, cmd, self.address(arg)?)?,
            4 | 6 => {
                let len = self.count.next_multiple_of(8);
                let external = span(ram, self.address(arg)? & !7, len)?;
                let offset = if op == 4 { self.input } else { self.output };
                let internal = span(mem, offset & !3, len)?;
                if op == 4 {
                    mem[internal].copy_from_slice(&ram[external]);
                } else {
                    ram[external].copy_from_slice(&mem[internal]);
                }
            }
            5 if cmd & 0x00fe_0000 == 0 => dsp::resample(self, mem, ram, cmd, self.address(arg)?)?,
            7 => {
                let index = ((arg >> 24) & 0x3f) as usize;
                *self.segments.get_mut(index).ok_or(Fault::RspBounds(arg))? =
                    (arg & 0xff_ffff) as usize;
            }
            8 if cmd & AUX == 0 => {
                self.input = buffer(cmd);
                self.output = hi;
                self.count = size;
            }
            8 => self.aux = [buffer(cmd), hi, lo],
            9 if cmd & AUX != 0 => self.levels = [cmd as i16 as i32, arg as i16 as i32],
            9 => {
                let channel = usize::from(cmd & (2 << 16) == 0);
                if cmd & (4 << 16) != 0 {
                    self.volume[channel] = cmd as i16;
                } else {
                    self.target[channel] = cmd as i16;
                    self.rate[channel] = arg as i32;
                }
            }
            10 => {
                let len = size.next_multiple_of(16);
                let src = span(mem, buffer(cmd), len)?;
                span(mem, hi, len)?;
                mem.copy_within(src, hi);
            }
            11 => {
                let len = usize::from(cmd as u16).next_multiple_of(8);
                if len > 16 * 32 {
                    return Err(Fault::RspBounds((BOOK + len) as u32));
                }
                let src = span(ram, self.address(arg)?, len)?;
                mem[BOOK..BOOK + len].copy_from_slice(&ram[src]);
                self.book_len = len;
            }
            12 => {
                let len = self.count.next_multiple_of(32);
                span(mem, hi, len)?;
                span(mem, lo, len)?;
                let gain = cmd as i16 as i32;
                for i in (0..len).step_by(2) {
                    let sum = sample(mem, lo + i) + ((sample(mem, hi + i) * gain) >> 15);
                    store(mem, lo + i, sum);
                }
            }
            13 => {
                let len = self.count.next_multiple_of(16);
                span(mem, hi, len)?;
                span(mem, lo, len)?;
                span(mem, self.output, 2 * len)?;
                for i in (0..len).step_by(2) {
                    let left = sample(mem, hi + i);
                    let right = sample(mem, lo + i);
                    store(mem, self.output + 2 * i, left);
                    store(mem, self.output + 2 * i + 2, right);
                }
            }
            14 => dsp::pole(self, mem, ram, cmd, self.address(arg)?)?,
            15 => self.loop_at = self.address(arg)?,
            _ => return Err(Fault::RspCommand(cmd)),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic command lists and coefficients only. No cartridge or PIF ROM.
    fn guest() -> [u8; 4096] {
        let mut ram = [0; 4096];
        ram[3] = 1;
        ram[0x28..0x2c].copy_from_slice(&0x1dc8_138cu32.to_be_bytes());
        ram[0x30..0x34].copy_from_slice(&0xf000_0f00u32.to_be_bytes());
        ram
    }

    fn execute(ram: &mut [u8], mem: &mut [u8], cmds: &[(u32, u32)]) -> Result {
        for (i, (cmd, arg)) in cmds.iter().enumerate() {
            let p = 0x400 + i * 8;
            ram[p..p + 4].copy_from_slice(&cmd.to_be_bytes());
            ram[p + 4..p + 8].copy_from_slice(&arg.to_be_bytes());
        }
        run(ram, mem, 0x400, cmds.len() * 8, 0, LUT_END)
    }

    fn samples<const N: usize>(data: &[u8], at: usize) -> [i32; N] {
        core::array::from_fn(|i| sample(data, at + i * 2))
    }

    #[test]
    fn segment_load_move_saturating_mix_and_stereo_dma() {
        let mut ram = guest();
        let mut mem = [0; 4096];
        for (i, value) in [30000, -30000, 100, -21].into_iter().enumerate() {
            store(&mut ram, 0x600 + i * 2, value);
        }
        execute(
            &mut ram,
            &mut mem,
            &[
                (0x0700_0000, 0x0100_0600),
                (0x0800_0000, 0x0080_0020),
                (0x0400_0000, 0x0100_0000),
                (0x0a00_0000, 0x0040_0020),
                (0x0c00_4000, 0x0000_0040),
                (0x0d00_0000, 0x0000_0040),
                (0x0800_0000, 0x0080_0040),
                (0x0600_0000, 0x0100_0100),
                (0x0200_0080, 1),
            ],
        )
        .unwrap();
        assert_eq!(
            samples(&ram, 0x700),
            [30000, 32767, -30000, -32768, 100, 150, -21, -32]
        );
        assert_eq!(&mem[PCM + 0x80..PCM + 0x90], &[0; 16]);
    }

    #[test]
    fn adpcm_signed_nibbles_predictor_and_redirected_loop_state() {
        let mut ram = guest();
        let mut mem = [0; 4096];
        store(&mut ram, 0x610, 2048); // one tap with gain 1.0
        mem[PCM..PCM + 3].copy_from_slice(&[0x10, 0x18, 0x70]);
        let book = (0x0b00_0020, 0x600);
        let buffers = (0x0800_0000, 0x0040_0020);
        execute(&mut ram, &mut mem, &[book, buffers, (0x0101_0000, 0x700)]).unwrap();
        assert_eq!(samples(&ram, 0x700), [2, -14, -2, 14]);
        assert_eq!(&mem[PCM + 0x40..PCM + 0x60], &[0; 32]);
        assert_eq!(&mem[PCM + 0x60..PCM + 0x80], &ram[0x700..0x720]);

        store(&mut ram, 0x79e, 1500);
        execute(
            &mut ram,
            &mut mem,
            &[book, buffers, (0x0f00_0000, 0x780), (0x0102_0000, 0x700)],
        )
        .unwrap();
        assert_eq!(sample(&mem, PCM + 0x5e), 1500);
        assert_eq!(sample(&ram, 0x700), 1502);
    }

    #[test]
    fn resampler_uses_guest_phase_table_and_four_sample_history() {
        let mut ram = guest();
        let mut mem = [0; 4096];
        store(&mut ram, LUT + 6, 0x4000);
        store(&mut ram, LUT + 32 * 8 + 6, 0x2000);
        for i in 0..4 {
            store(&mut mem, PCM + i * 2, (i as i32 + 1) * 400);
        }
        let buffers = (0x0800_0000, 0x0040_0010);
        execute(&mut ram, &mut mem, &[buffers, (0x0501_4000, 0x700)]).unwrap();
        assert_eq!(
            samples(&mem, PCM + 0x40),
            [0, 0, 200, 100, 400, 200, 600, 300]
        );
        assert_eq!(samples(&ram, 0x700), [400, 800, 1200, 1600, 0]);
        store(&mut mem, PCM, 2000);
        execute(&mut ram, &mut mem, &[buffers, (0x0500_4000, 0x700)]).unwrap();
        assert_eq!(samples(&mem, PCM + 0x40), [800, 400, 1000, 500]);
        execute(&mut ram, &mut mem, &[buffers, (0x0501_0800, 0x700)]).unwrap();
        assert_eq!(word(&ram, 0x708), 0x8000_0000);
    }

    #[test]
    fn pole_filter_in_place_uses_feedback_and_saves_a_tail() {
        let mut ram = guest();
        let mut mem = [0; 4096];
        store(&mut ram, 0x610, 8192);
        store(&mut ram, 0x706, 100);
        store(&mut mem, PCM, 200);
        store(&mut mem, PCM + 14, -200);
        execute(
            &mut ram,
            &mut mem,
            &[
                (0x0b00_0020, 0x600),
                (0x0800_0000, 16),
                (0x0e00_4000, 0x700),
            ],
        )
        .unwrap();
        assert_eq!(samples(&mem, PCM), [250, 100, 0, 0, 0, 0, 0, -200]);
        assert_eq!(samples(&ram, 0x700), [0, 0, 0, -200]);
    }

    #[test]
    fn goldeneye_linear_envelope_continues_across_lists_and_mixes_aux() {
        let mut ram = guest();
        let mut mem = [0; 4096];
        for i in 0..8 {
            store(&mut mem, PCM + 2 * i, 32767);
        }
        let aux = (0x0808_0080, 0x00c0_0100);
        execute(
            &mut ram,
            &mut mem,
            &[
                (0x0800_0000, 0x0040_0008),
                aux,
                (0x0906_0000, 0),
                (0x0902_2000, 0x2000_0000), // left ramp
                (0x0904_4000, 0),
                (0x0900_4000, 0), // right constant
                (0x0908_4000, 0x2000),
                (0x0309_0000, 0x700),
            ],
        )
        .unwrap();
        assert_eq!(samples(&mem, PCM + 0x40), [511, 1023, 1535, 2047]);
        assert_eq!(sample(&mem, PCM + 0x80), 8191);
        assert_eq!(sample(&mem, PCM + 0xc0), 255);
        assert_eq!(sample(&mem, PCM + 0x100), 4095);
        execute(
            &mut ram,
            &mut mem,
            &[(0x0800_0000, 0x0140_0010), aux, (0x0300_0000, 0x700)],
        )
        .unwrap();
        assert_eq!(samples(&mem, PCM + 0x140), [2559, 3071, 3583, 4095, 4095]);
        assert_eq!(sample(&mem, PCM + 0x100), 4095);
    }

    #[test]
    fn standard_abi_uses_exponential_volume_ramp() {
        let mut ram = guest();
        ram[0x28..0x2c].copy_from_slice(&0x1e24_138cu32.to_be_bytes());
        let mut mem = [0; 4096];
        for i in 0..8 {
            store(&mut mem, PCM + 2 * i, 16384);
        }
        execute(
            &mut ram,
            &mut mem,
            &[
                (0x0800_0000, 0x0040_0010),
                (0x0808_0080, 0),
                (0x0906_1000, 0),
                (0x0902_4000, 0x0002_0000),
                (0x0908_4000, 0),
                (0x0301_0000, 0x700),
            ],
        )
        .unwrap();
        assert_eq!(
            samples(&mem, PCM + 0x40),
            [1408, 1792, 2176, 2560, 2944, 3328, 3712, 4096]
        );
    }

    #[test]
    fn malformed_tasks_report_the_fault_instead_of_silently_succeeding() {
        let mut ram = guest();
        let mut mem = [0; 4096];
        assert!(matches!(
            run(&mut ram, &mut mem, 0x400, 8, 0, 64),
            Err(Fault::RspMicrocode(_))
        ));
        for cmd in [0x1000_1234, 0x0502_8000] {
            assert_eq!(
                execute(&mut ram, &mut mem, &[(cmd, 0)]),
                Err(Fault::RspCommand(cmd))
            );
        }
        for command in [
            (0x0200_ffff, 0x20),
            (0x0a00_0000, 0x0ff0_0040),
            (0x0b00_ffff, 0),
            (0x0400_0000, 0xff8),
            (0x0600_0000, 0x2000),
            (0x0501_8000, 0xff8),
            (0x0101_0000, 0),
            (0x0301_0000, 0xff0),
        ] {
            let result = execute(&mut ram, &mut mem, &[(0x0800_0000, 0x0040_0020), command]);
            assert!(matches!(result, Err(Fault::RspBounds(_))), "{command:x?}");
        }
        ram[0x28] ^= 1;
        assert!(matches!(
            execute(&mut ram, &mut mem, &[(0, 0)]),
            Err(Fault::RspMicrocode(_))
        ));
    }
}
