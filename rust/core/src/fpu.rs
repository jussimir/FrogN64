//! VR4300 COP1. The Allegrex has no double precision unit. Integer significands
//! keep single/double precision, rounding and guest flags independent of the
//! host floating-point environment. See NEC VR4300 manual, chapters 7, 8, 17.

const IX: u32 = 1;
const UNDERFLOW: u32 = 2;
const OVERFLOW: u32 = 4;
const DIV_ZERO: u32 = 8;
const INVALID: u32 = 16;
const UNIMPLEMENTED: u32 = 32;
const CONDITION: u32 = 1 << 23;
const FLUSH: u32 = 1 << 24;
const CAUSES: u32 = 63 << 12;
const FR: u32 = 1 << 26;

// Leave one bit of headroom for addition. Low bits discarded by alignment
// or division are ORed into bit zero ("sticky") for the final rounding step.
const ONE: u64 = 1 << 62;

#[derive(Default)]
pub(crate) struct Fpu {
    regs: [u64; 32],
    control: u32,
}

/// An enabled floating-point exception. The destination must not be changed.
pub(crate) struct Trap;

impl Fpu {
    pub fn control(&self) -> u32 {
        self.control
    }

    pub fn write_control(&mut self, value: u32) -> Result<(), Trap> {
        self.control = value & 0x0183_ffff;
        self.check(self.control >> 12 & 63)
    }

    fn check(&self, flags: u32) -> Result<(), Trap> {
        let enables = (self.control >> 7 & 31) | UNIMPLEMENTED;
        if flags & enables != 0 {
            Err(Trap)
        } else {
            Ok(())
        }
    }

    fn signal(&mut self, flags: u32) -> Result<(), Trap> {
        self.control |= flags << 12;
        self.check(flags)?;
        self.control |= flags << 2;
        Ok(())
    }

    pub fn condition(&self) -> bool {
        self.control & CONDITION != 0
    }

    // With FR clear, 32-bit transfers address the low word of the even FPR
    // and its high word through the adjacent odd FGR. Memory is big-endian.
    fn index(reg: usize, status: u32) -> usize {
        if status & FR == 0 { reg & !1 } else { reg }
    }

    pub fn read_word(&self, reg: usize, status: u32) -> u32 {
        let slot = Self::index(reg, status);
        (self.regs[slot] >> ((reg - slot) * 32)) as u32
    }

    pub fn write_word(&mut self, reg: usize, status: u32, word: u32) {
        let slot = Self::index(reg, status);
        let shift = (reg - slot) * 32;
        let mask = 0xffff_ffffu64 << shift;
        self.regs[slot] = (self.regs[slot] & !mask) | (u64::from(word) << shift);
    }

    pub fn read_double(&self, reg: usize, status: u32) -> u64 {
        self.regs[Self::index(reg, status)]
    }

    pub fn write_double(&mut self, reg: usize, status: u32, value: u64) {
        self.regs[Self::index(reg, status)] = value;
    }

    pub fn compute(&mut self, ins: u32, status: u32) -> Result<(), Trap> {
        let fmt = (ins >> 21) & 31;
        let ft = (ins >> 16 & 31) as usize;
        let fs = (ins >> 11 & 31) as usize;
        let fd = (ins >> 6 & 31) as usize;
        let op = ins & 63;
        let a = self.read_double(fs, status);
        if op == 6 && matches!(fmt, 16 | 17) {
            // MOV copies the whole register, including any NaN payload.
            self.regs[fd] = a;
            return Ok(());
        }
        self.control &= !CAUSES;
        let source = match fmt {
            16 => Format::SINGLE,
            17 => Format::DOUBLE,
            20 | 21 if matches!(op, 32 | 33) => {
                let integer = if fmt == 20 { a as i32 as i64 } else { a as i64 };
                if !(-(1i64 << 55)..1i64 << 55).contains(&integer) {
                    return self.signal(UNIMPLEMENTED);
                }
                let dest = if op == 32 {
                    Format::SINGLE
                } else {
                    Format::DOUBLE
                };
                self.regs[fd] = self.pack(dest, Number::integer(integer))?;
                return Ok(());
            }
            _ => return self.signal(UNIMPLEMENTED),
        };
        let x = source.decode(a);
        let y = source.decode(self.regs[ft]);
        if op >= 48 {
            let unordered = x.is_nan() || y.is_nan();
            if unordered && (op & 8 != 0 || x.signaling() || y.signaling()) {
                self.signal(INVALID)?;
            }
            let predicate = if unordered {
                1
            } else if x.equals(y) {
                2
            } else if x.less(y) {
                4
            } else {
                0
            };
            self.control =
                (self.control & !CONDITION) | if op & predicate != 0 { CONDITION } else { 0 };
            return Ok(());
        }
        let value = match op {
            0..=5 | 7 => self.arithmetic(source, x, y, op)?,
            8..=15 | 36 | 37 => {
                let long = op < 12 || op == 37;
                let mode = if op < 16 { op & 3 } else { self.control & 3 };
                self.convert_integer(x, long, mode)?
            }
            32 if fmt == 17 => self.convert_float(Format::SINGLE, x)?,
            33 if fmt == 16 => self.convert_float(Format::DOUBLE, x)?,
            _ => return self.signal(UNIMPLEMENTED),
        };
        self.regs[fd] = value;
        Ok(())
    }

    fn arithmetic(
        &mut self,
        fmt: Format,
        mut x: Number,
        mut y: Number,
        op: u32,
    ) -> Result<u64, Trap> {
        if x.unimplemented() || (op <= 3 && y.unimplemented()) {
            self.signal(UNIMPLEMENTED)?;
        }
        if x.is_nan() || (op <= 3 && y.is_nan()) {
            return self.invalid(fmt);
        }
        let sign = x.neg ^ y.neg;
        let result = match op {
            0 | 1 => {
                y.neg ^= op == 1;
                if x.is_inf() && y.is_inf() && x.neg != y.neg {
                    return self.invalid(fmt);
                }
                if x.abs_less(y) {
                    core::mem::swap(&mut x, &mut y);
                }
                if x.neg != y.neg && x.same_magnitude(y) {
                    Number::zero(self.control & 3 == 3)
                } else if x.is_inf() || y.is_zero() {
                    x
                } else {
                    let shifted = jam(y.sig, (x.exp - y.exp) as u32);
                    let sum = if x.neg == y.neg {
                        x.sig + shifted
                    } else {
                        x.sig - shifted
                    };
                    Number::normalize(x.neg, x.exp, sum)
                }
            }
            2 => {
                if (x.is_inf() && y.is_zero()) || (y.is_inf() && x.is_zero()) {
                    return self.invalid(fmt);
                }
                if x.is_inf() || y.is_inf() {
                    Number::infinity(sign)
                } else if x.is_zero() || y.is_zero() {
                    Number::zero(sign)
                } else {
                    let product = u128::from(x.sig) * u128::from(y.sig);
                    let sticky = (product & (u128::from(ONE) - 1) != 0) as u64;
                    Number::normalize(sign, x.exp + y.exp, (product >> 62) as u64 | sticky)
                }
            }
            3 => {
                if (x.is_zero() && y.is_zero()) || (x.is_inf() && y.is_inf()) {
                    return self.invalid(fmt);
                }
                if x.is_inf() {
                    Number::infinity(sign)
                } else if y.is_zero() {
                    self.signal(DIV_ZERO)?;
                    Number::infinity(sign)
                } else if x.is_zero() || y.is_inf() {
                    Number::zero(sign)
                } else {
                    let dividend = u128::from(x.sig) << 63;
                    let divisor = u128::from(y.sig);
                    let q = dividend / divisor;
                    let sticky = (q * divisor != dividend) as u64;
                    Number::normalize(sign, x.exp - y.exp - 1, q as u64 | sticky)
                }
            }
            4 => {
                if x.neg && !x.is_zero() {
                    return self.invalid(fmt);
                }
                if x.is_zero() || x.is_inf() {
                    x
                } else {
                    let radicand = u128::from(x.sig) << (62 + (x.exp & 1));
                    let root = radicand.isqrt();
                    let sticky = (root * root != radicand) as u64;
                    Number {
                        neg: false,
                        exp: x.exp >> 1,
                        sig: root as u64 | sticky,
                    }
                }
            }
            5 => Number { neg: false, ..x },
            7 => Number { neg: !x.neg, ..x },
            _ => unreachable!(),
        };
        self.pack(fmt, result)
    }

    fn invalid(&mut self, fmt: Format) -> Result<u64, Trap> {
        self.signal(INVALID)?;
        // Legacy MIPS quiet NaN has the most significant fraction bit clear.
        Ok(fmt.infinity() | (fmt.hidden() / 2 - 1))
    }

    fn convert_float(&mut self, dest: Format, x: Number) -> Result<u64, Trap> {
        if x.unimplemented() {
            self.signal(UNIMPLEMENTED)?;
        }
        if x.is_nan() {
            return self.invalid(dest);
        }
        self.pack(dest, x)
    }

    fn convert_integer(&mut self, x: Number, long: bool, mode: u32) -> Result<u64, Trap> {
        if x.is_zero() {
            return Ok(0);
        }
        if x.unimplemented() || x.is_nan() || x.is_inf() || x.exp > 53 {
            self.signal(UNIMPLEMENTED)?;
        }
        let (mag, inexact) = round(x.sig, (62 - x.exp) as u32, x.neg, mode);
        let value = if x.neg { -(mag as i64) } else { mag as i64 };
        let limit = if long { 1i64 << 53 } else { 1i64 << 31 };
        if !(-limit..limit).contains(&value) {
            self.signal(UNIMPLEMENTED)?;
        }
        if inexact {
            self.signal(IX)?;
        }
        Ok(if long {
            value as u64
        } else {
            value as u32 as u64
        })
    }

    fn pack(&mut self, fmt: Format, x: Number) -> Result<u64, Trap> {
        let sign = if x.neg { fmt.sign() } else { 0 };
        if x.is_zero() {
            return Ok(sign);
        }
        if x.is_inf() {
            return Ok(sign | fmt.infinity());
        }
        let mode = self.control & 3;
        let away = (mode == 2 && !x.neg) || (mode == 3 && x.neg);
        let (mut mantissa, inexact) = round(x.sig, 62 - fmt.bits, x.neg, mode);
        let mut exp = x.exp + fmt.bias;
        if mantissa >= 2 * fmt.hidden() {
            exp += 1;
            mantissa >>= 1;
        }
        if exp <= 0 {
            if self.control & FLUSH == 0 || self.control & ((UNDERFLOW | IX) << 7) != 0 {
                self.signal(UNIMPLEMENTED)?;
            }
            self.signal(UNDERFLOW | IX)?;
            return Ok(sign | if away { fmt.hidden() } else { 0 });
        }
        if exp > 2 * fmt.bias {
            self.signal(OVERFLOW | IX)?;
            return Ok(sign
                | if mode == 0 || away {
                    fmt.infinity()
                } else {
                    fmt.infinity() - 1
                });
        }
        if inexact {
            self.signal(IX)?;
        }
        Ok(sign | ((exp as u64) << fmt.bits) | (mantissa & (fmt.hidden() - 1)))
    }
}

#[derive(Clone, Copy)]
struct Format {
    bits: u32,
    bias: i32,
}
impl Format {
    const SINGLE: Self = Self {
        bits: 23,
        bias: 127,
    };
    const DOUBLE: Self = Self {
        bits: 52,
        bias: 1023,
    };
    fn hidden(self) -> u64 {
        1 << self.bits
    }
    fn infinity(self) -> u64 {
        ((2 * self.bias + 1) as u64) << self.bits
    }
    fn sign(self) -> u64 {
        self.infinity() + self.hidden()
    }
    fn decode(self, raw: u64) -> Number {
        let neg = raw & self.sign() != 0;
        let exp = ((raw & self.infinity()) >> self.bits) as i32;
        let fraction = (raw & (self.hidden() - 1)) << (62 - self.bits);
        match exp {
            0 => Number {
                neg,
                exp: ZERO,
                sig: fraction,
            },
            e if e == 2 * self.bias + 1 => Number {
                neg,
                exp: INFINITY,
                sig: fraction,
            },
            _ => Number {
                neg,
                exp: exp - self.bias,
                sig: ONE | fraction,
            },
        }
    }
}

// Sentinels outside the range of finite intermediate exponents.
const ZERO: i32 = -4096;
const INFINITY: i32 = 4096;

#[derive(Clone, Copy)]
struct Number {
    neg: bool,
    exp: i32,
    sig: u64,
}
impl Number {
    fn zero(neg: bool) -> Self {
        Self {
            neg,
            exp: ZERO,
            sig: 0,
        }
    }
    fn infinity(neg: bool) -> Self {
        Self {
            neg,
            exp: INFINITY,
            sig: 0,
        }
    }
    fn is_zero(self) -> bool {
        self.exp == ZERO && self.sig == 0
    }
    fn is_inf(self) -> bool {
        self.exp == INFINITY && self.sig == 0
    }
    fn is_nan(self) -> bool {
        self.exp == INFINITY && self.sig != 0
    }
    fn signaling(self) -> bool {
        self.is_nan() && self.sig & (ONE >> 1) != 0
    }
    fn unimplemented(self) -> bool {
        (self.exp == ZERO && self.sig != 0) || (self.is_nan() && !self.signaling())
    }
    fn same_magnitude(self, rhs: Self) -> bool {
        self.exp == rhs.exp && self.sig == rhs.sig
    }
    fn equals(self, rhs: Self) -> bool {
        self.same_magnitude(rhs) && (self.neg == rhs.neg || self.is_zero())
    }
    fn abs_less(self, rhs: Self) -> bool {
        (self.exp, self.sig) < (rhs.exp, rhs.sig)
    }
    fn less(self, rhs: Self) -> bool {
        if self.neg != rhs.neg {
            self.neg && !self.equals(rhs)
        } else if self.neg {
            rhs.abs_less(self)
        } else {
            self.abs_less(rhs)
        }
    }
    fn integer(value: i64) -> Self {
        if value == 0 {
            Self::zero(false)
        } else {
            Self::normalize(value < 0, 62, value.unsigned_abs())
        }
    }
    fn normalize(neg: bool, mut exp: i32, mut sig: u64) -> Self {
        if sig >= ONE * 2 {
            sig = jam(sig, 1);
            exp += 1;
        } else if sig < ONE {
            let amount = sig.leading_zeros() - 1;
            sig <<= amount;
            exp -= amount as i32;
        }
        Self { neg, exp, sig }
    }
}

fn jam(value: u64, shift: u32) -> u64 {
    if shift >= 64 {
        return u64::from(value != 0);
    }
    (value >> shift) | u64::from(value & ((1 << shift) - 1) != 0)
}

// All callers discard at least one bit. For tiny magnitudes, clamp the
// shift before applying the directed rounding rule to avoid oversized shifts.
fn round(sig: u64, shift: u32, neg: bool, mode: u32) -> (u64, bool) {
    let (kept, remainder, half) = if shift >= 64 {
        (0, sig, 1 << 63)
    } else {
        (sig >> shift, sig & ((1 << shift) - 1), 1 << (shift - 1))
    };
    let increment = match mode {
        0 => remainder > half || (remainder == half && kept & 1 != 0),
        2 => !neg && remainder != 0,
        3 => neg && remainder != 0,
        _ => false,
    };
    (kept + u64::from(increment), remainder != 0)
}
