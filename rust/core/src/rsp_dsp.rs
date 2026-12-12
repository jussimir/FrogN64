//! Integer DSP for ABI1. Keep the transfer units used by the RSP (8 samples).
use super::{AUX, BOOK, INIT, LUT, Result, Task, sample, span, store, word};
use crate::Fault;

fn record(ram: &mut [u8], at: usize, len: usize) -> Result<&mut [u8]> {
    let range = span(ram, at, len)?;
    Ok(&mut ram[range])
}

// Each 9-byte VADPCM packet expands into two groups of eight samples.
// The first 32 bytes of output are always the previous frame, including
// after A_LOOP redirects the history read to another RDRAM address.
pub(super) fn adpcm(t: &Task, mem: &mut [u8], ram: &mut [u8], cmd: u32, at: usize) -> Result {
    let packets = t.count.div_ceil(32);
    span(mem, t.input, packets * 9)?;
    span(mem, t.output, 32 + packets * 32)?;
    let saved = span(ram, at, 32)?;
    let mut dst = t.output + 32;
    if cmd & INIT != 0 {
        mem[t.output..dst].fill(0);
    } else {
        let history = if cmd & (2 << 16) != 0 { t.loop_at } else { at };
        mem[t.output..dst].copy_from_slice(&ram[span(ram, history, 32)?]);
    }
    for packet in 0..packets {
        let src = t.input + packet * 9;
        let scale = (mem[src] >> 4).min(12);
        let predictor = usize::from(mem[src] & 15) * 32;
        if predictor + 32 > t.book_len {
            return Err(Fault::RspBounds((BOOK + predictor) as u32));
        }
        let coeff = BOOK + predictor;
        let residual: [i32; 16] = core::array::from_fn(|i| {
            let byte = mem[src + 1 + i / 2];
            let high = if i & 1 == 0 { byte } else { byte << 4 };
            i32::from((high as i8) >> 4) << scale
        });
        for block in residual.as_chunks::<8>().0 {
            let history = [sample(mem, dst - 4), sample(mem, dst - 2)];
            for i in 0..8 {
                let mut acc = i64::from(block[i]) << 11;
                acc += i64::from(history[0] * sample(mem, coeff + i * 2));
                acc += i64::from(history[1] * sample(mem, coeff + 16 + i * 2));
                for j in 0..i {
                    acc += i64::from(block[i - j - 1] * sample(mem, coeff + 16 + j * 2));
                }
                store(mem, dst + i * 2, (acc >> 11) as i32);
            }
            dst += 16;
        }
    }
    ram[saved].copy_from_slice(&mem[dst - 32..dst]);
    Ok(())
}

pub(super) fn resample(t: &Task, mem: &mut [u8], ram: &mut [u8], cmd: u32, at: usize) -> Result {
    let len = t.count.next_multiple_of(16);
    span(mem, t.output, len)?;
    let state = record(ram, at, 10)?;
    let start = t.input - 8;
    let pitch = usize::from(cmd as u16) * 2;
    let mut phase = if cmd & INIT == 0 {
        usize::from(sample(state, 8) as u16)
    } else {
        0
    };
    let consumed = (phase + pitch * (len / 2)) >> 16;
    span(mem, start, 8 + consumed * 2)?;
    if cmd & INIT != 0 {
        mem[start..t.input].fill(0);
    } else {
        mem[start..t.input].copy_from_slice(&state[..8]);
    }
    for dst in (t.output..t.output + len).step_by(2) {
        let pos = start + (phase >> 16) * 2;
        let filter = LUT + ((phase >> 10) & 63) * 8;
        let mut acc = 0i64;
        for tap in [0, 2, 4, 6] {
            acc += i64::from(sample(mem, pos + tap) * sample(mem, filter + tap));
        }
        store(mem, dst, (acc >> 15) as i32);
        phase += pitch;
    }
    let tail = start + consumed * 2;
    state[..8].copy_from_slice(&mem[tail..tail + 8]);
    state[8..].copy_from_slice(&(phase as u16).to_be_bytes());
    Ok(())
}

pub(super) fn pole(t: &Task, mem: &mut [u8], ram: &mut [u8], cmd: u32, at: usize) -> Result {
    if t.count == 0 {
        return Ok(());
    }
    if t.book_len < 32 {
        return Err(Fault::RspCommand(cmd));
    }
    let len = t.count.next_multiple_of(16);
    span(mem, t.input, len)?;
    span(mem, t.output, len)?;
    let state = record(ram, at, 8)?;
    let gain = i32::from(cmd as u16);
    let mut history = if cmd & INIT == 0 {
        [sample(state, 4), sample(state, 6)]
    } else {
        [0; 2]
    };
    let feedback: [i32; 8] = core::array::from_fn(|i| sample(mem, BOOK + 16 + i * 2));
    for (i, value) in feedback.iter().enumerate() {
        store(mem, BOOK + 16 + i * 2, ((value * gain) >> 14) as i16 as i32);
    }
    for offset in (0..len).step_by(16) {
        let block: [i32; 8] = core::array::from_fn(|i| sample(mem, t.input + offset + i * 2));
        let dst = t.output + offset;
        for i in 0..8 {
            let mut acc = i64::from(block[i] * gain)
                + i64::from(history[0] * sample(mem, BOOK + i * 2))
                + i64::from(history[1] * feedback[i]);
            for j in 0..i {
                acc += i64::from(block[i - 1 - j] * sample(mem, BOOK + 16 + j * 2));
            }
            store(mem, dst + i * 2, (acc >> 14) as i32);
        }
        history = [sample(mem, dst + 12), sample(mem, dst + 14)];
    }
    let end = t.output + len;
    state.copy_from_slice(&mem[end - 8..end]);
    Ok(())
}

// Signed 16.16 volume lanes. GoldenEye uses a linear increment per group
// of eight, while the standard ABI advances an exponential target each group.
struct Ramp {
    current: i64,
    target: i64,
    step: i64,
    rate: i32,
    sequence: i32,
}

impl Ramp {
    fn start(t: &Task, i: usize) -> Self {
        let rate = t.rate[i];
        Self {
            current: i64::from(t.volume[i]) << 16,
            target: i64::from(t.target[i]) << 16,
            step: i64::from(rate / 8),
            rate,
            sequence: i32::from(t.volume[i]).wrapping_mul(rate),
        }
    }

    fn restore(data: &[u8], i: usize) -> Self {
        let fetch = |offset| word(data, offset + i * 4) as i32;
        Self {
            current: i64::from(fetch(32)),
            target: i64::from(fetch(8)),
            step: i64::from(fetch(16)),
            rate: fetch(16),
            sequence: fetch(24),
        }
    }

    fn save(&self, data: &mut [u8], i: usize, linear: bool) {
        let mut put = |offset, n: i32| {
            let at = offset + i * 4;
            data[at..at + 4].copy_from_slice(&n.to_be_bytes());
        };
        put(8, self.target as i32);
        put(16, if linear { self.step as i32 } else { self.rate });
        if !linear {
            put(24, self.sequence);
        }
        put(32, self.current as i32);
    }

    fn next(&mut self, exponentiate: bool) -> i32 {
        if exponentiate && self.current != self.target {
            self.sequence = ((i64::from(self.sequence) * i64::from(self.rate)) >> 16) as i32;
            self.step = (i64::from(self.sequence) - self.current) >> 3;
        }
        self.current += self.step;
        if (self.step > 0 && self.current >= self.target)
            || (self.step <= 0 && self.current <= self.target)
        {
            self.current = self.target;
            self.step = 0;
        }
        (self.current >> 16) as i16 as i32
    }
}

pub(super) fn envelope(t: &Task, mem: &mut [u8], ram: &mut [u8], cmd: u32, at: usize) -> Result {
    let state = record(ram, at, 80)?;
    let outputs = [t.output, t.aux[0], t.aux[1], t.aux[2]];
    let channels = if cmd & AUX != 0 { 4 } else { 2 };
    let len = if t.goldeneye {
        t.count & !1
    } else {
        t.count.next_multiple_of(16)
    };
    span(mem, t.input, len)?;
    for &dst in &outputs[..channels] {
        span(mem, dst, len)?;
    }

    let init = cmd & INIT != 0;
    let levels = if init {
        t.levels
    } else {
        [sample(state, 6), sample(state, 2)]
    };
    let mut ramps: [Ramp; 2] = core::array::from_fn(|i| {
        if init {
            Ramp::start(t, i)
        } else {
            Ramp::restore(state, i)
        }
    });
    for offset in (0..len).step_by(2) {
        let update = !t.goldeneye && offset & 15 == 0;
        let volumes = [ramps[0].next(update), ramps[1].next(update)];
        let source = sample(mem, t.input + offset);
        for (i, &base) in outputs[..channels].iter().enumerate() {
            let gain = ((volumes[i & 1] * levels[i / 2] + 0x4000) >> 15).min(32767);
            let dst = base + offset;
            let mixed = sample(mem, dst) + ((source * gain) >> 15);
            store(mem, dst, mixed);
        }
    }
    store(state, 2, levels[1]);
    store(state, 6, levels[0]);
    for (i, lane) in ramps.iter().enumerate() {
        lane.save(state, i, t.goldeneye);
    }
    Ok(())
}
