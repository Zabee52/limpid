//! Integers of any size and exact decimals, written on the standard library.
//!
//! Nothing outside this module sees how either is stored.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

const BASE: u64 = 1_000_000_000;
const BASE_DIGITS: usize = 9;
/// The most limbs a number may have. A result that needs more is refused instead of computed,
/// so that repeated squaring cannot take the process down.
const MAX_LIMBS: usize = 1200;
/// Digits a quotient keeps beyond what the operands had.
const DIVISION_DIGITS: u32 = 40;

/// Why an operation has no result. A host matches it with a wildcard arm: a reason may be
/// added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MathError {
    DividedByZero,
    TooLarge,
    /// An integer was asked of NaN or an infinity, which have none.
    NotFinite(NonFinite),
    /// The same, asked of Ruby's Float, which words the refusal differently.
    FloatNotFinite(NonFinite),
}

/// Arithmetic on magnitudes: limbs in base 10^9, least significant first.
///
/// Every limb is below `BASE`, so each step stays inside `u64` by construction, and the callers
/// cap how many limbs a number may have. That is why this module alone computes with plain
/// operators.
#[allow(clippy::arithmetic_side_effects)]
mod limbs {
    use std::cmp::Ordering;

    use super::{BASE, BASE_DIGITS, MAX_LIMBS};

    pub(super) type Mag = Vec<u32>;

    pub(super) fn trim(mut m: Mag) -> Mag {
        while m.len() > 1 && m.last() == Some(&0) {
            m.pop();
        }
        if m.is_empty() {
            m.push(0);
        }
        m
    }

    pub(super) fn mag_is_zero(m: &[u32]) -> bool {
        m.iter().all(|&l| l == 0)
    }

    pub(super) fn mag_from_u128(mut n: u128) -> Mag {
        let mut m = Vec::new();
        loop {
            m.push((n % BASE as u128) as u32);
            n /= BASE as u128;
            if n == 0 {
                return m;
            }
        }
    }

    pub(super) fn mag_to_u128(m: &[u32]) -> Option<u128> {
        if m.len() > 4 {
            return None;
        }
        Some(m.iter().rev().fold(0u128, |acc, &l| acc * BASE as u128 + l as u128))
    }

    pub(super) fn mag_cmp(a: &[u32], b: &[u32]) -> Ordering {
        a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
    }

    pub(super) fn mag_add(a: &[u32], b: &[u32]) -> Mag {
        let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
        let mut out = Vec::with_capacity(long.len() + 1);
        let mut carry = 0u64;
        let mut rest = short.iter();
        for &x in long {
            let t = x as u64 + rest.next().copied().unwrap_or(0) as u64 + carry;
            out.push((t % BASE) as u32);
            carry = t / BASE;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        out
    }

    /// `a - b`, for `a >= b`.
    pub(super) fn mag_sub(a: &[u32], b: &[u32]) -> Mag {
        let mut out = Vec::with_capacity(a.len());
        let mut borrow = 0i64;
        let mut rest = b.iter();
        for &x in a {
            let mut t = x as i64 - rest.next().copied().unwrap_or(0) as i64 - borrow;
            borrow = 0;
            if t < 0 {
                t += BASE as i64;
                borrow = 1;
            }
            out.push(t as u32);
        }
        trim(out)
    }

    pub(super) fn mag_mul_small(a: &[u32], d: u32) -> Mag {
        let mut out = Vec::with_capacity(a.len() + 1);
        let mut carry = 0u64;
        for &x in a {
            let t = x as u64 * d as u64 + carry;
            out.push((t % BASE) as u32);
            carry = t / BASE;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        trim(out)
    }

    pub(super) fn mag_mul(a: &[u32], b: &[u32]) -> Mag {
        let mut out = vec![0u64; a.len() + b.len()];
        for (i, &x) in a.iter().enumerate() {
            let mut carry = 0u64;
            for (slot, &y) in out.iter_mut().skip(i).zip(b) {
                let t = *slot + x as u64 * y as u64 + carry;
                *slot = t % BASE;
                carry = t / BASE;
            }
            for slot in out.iter_mut().skip(i + b.len()) {
                if carry == 0 {
                    break;
                }
                let t = *slot + carry;
                *slot = t % BASE;
                carry = t / BASE;
            }
        }
        trim(out.into_iter().map(|l| l as u32).collect())
    }

    pub(super) fn mag_divrem_small(a: &[u32], d: u32) -> (Mag, u32) {
        let mut out = vec![0u32; a.len()];
        let mut rem = 0u64;
        for (slot, &x) in out.iter_mut().zip(a).rev() {
            let t = rem * BASE + x as u64;
            *slot = (t / d as u64) as u32;
            rem = t % d as u64;
        }
        (trim(out), rem as u32)
    }

    /// The limbs up to the highest that is not zero: none for zero.
    fn significant(m: &[u32]) -> &[u32] {
        let len = m.iter().rposition(|&limb| limb != 0).map_or(0, |top| top + 1);
        m.get(..len).unwrap_or(m)
    }

    /// Quotient and remainder, for a divisor that is not zero. Knuth's algorithm D (The Art of
    /// Computer Programming, volume 2, 4.3.1): each quotient limb is estimated from the top
    /// two limbs of what is left and the top limb of the divisor, which is at most two too
    /// many once the divisor is scaled to fill its top limb, so a division costs the product
    /// of the two lengths.
    pub(super) fn mag_divrem(a: &[u32], b: &[u32]) -> (Mag, Mag) {
        let (a, b) = (significant(a), significant(b));
        if mag_cmp(a, b) == Ordering::Less {
            return (vec![0], trim(a.to_vec()));
        }
        let (below, top) = match *b {
            [] => return (vec![0], vec![0]),
            [d] => {
                let (q, r) = mag_divrem_small(a, d);
                return (q, vec![r]);
            }
            [.., below, top] => (below, top),
        };
        // D1. Scaling both by the same number leaves the quotient as it is, and makes the
        // divisor's top limb at least half the base.
        let scale = (BASE / (top as u64 + 1)) as u32;
        let mut rest = mag_mul_small(a, scale);
        rest.resize(a.len() + 1, 0);
        let divisor = mag_mul_small(b, scale);
        let (top, below) = match *divisor {
            [.., below, top] => (top as u64, below as u64),
            _ => (top as u64, below as u64),
        };
        let mut quotient = vec![0u32; a.len() + 1 - b.len()];
        for (at, slot) in quotient.iter_mut().enumerate().rev() {
            // What is left of the dividend from this limb up: one limb more than the divisor.
            let Some(window) = rest.get_mut(at..at + b.len() + 1) else { break };
            let [.., third, second, first] = *window else { break };
            // D3. The estimate, from the top two limbs, corrected by the third.
            let head = first as u64 * BASE + second as u64;
            let (mut digit, mut left) = (head / top, head % top);
            while digit >= BASE || digit * below > left * BASE + third as u64 {
                digit -= 1;
                left += top;
                if left >= BASE {
                    break;
                }
            }
            // D4. Take the estimate times the divisor away.
            let (mut carry, mut borrow) = (0u64, 0u64);
            for (limb, &d) in window.iter_mut().zip(&divisor) {
                let product = digit * d as u64 + carry;
                carry = product / BASE;
                let take = product % BASE + borrow;
                borrow = (take > *limb as u64) as u64;
                *limb = (*limb as u64 + borrow * BASE - take) as u32;
            }
            let take = carry + borrow;
            let overdrawn = window.last().is_some_and(|&last| take > last as u64);
            if let Some(last) = window.last_mut() {
                *last = (*last as u64 + overdrawn as u64 * BASE - take) as u32;
            }
            // D6. One too many, which is rare: put the divisor back once. The carry out of the
            // top limb is the one the subtraction borrowed.
            if overdrawn {
                digit -= 1;
                let mut carry = 0u64;
                for (limb, &d) in window.iter_mut().zip(&divisor) {
                    let sum = *limb as u64 + d as u64 + carry;
                    *limb = (sum % BASE) as u32;
                    carry = sum / BASE;
                }
                if let Some(last) = window.last_mut() {
                    *last = ((*last as u64 + carry) % BASE) as u32;
                }
            }
            *slot = digit as u32;
        }
        // D8. What is left is the remainder, scaled as the operands were.
        rest.truncate(b.len());
        (trim(quotient), mag_divrem_small(&rest, scale).0)
    }

    /// The magnitude whose digits in `radix`, most significant first, are `digits`, or `None`
    /// once it needs more limbs than a number may have. A limb's worth of digits goes in at a
    /// time, so the work is the digits times the limbs over that many.
    pub(super) fn mag_from_digits(digits: &[u32], radix: u32) -> Option<Mag> {
        if !(2..=36).contains(&radix) {
            return None;
        }
        // The most digits whose value is below the base.
        let mut per_limb = 1;
        let mut span = radix as u64;
        while span * (radix as u64) < BASE {
            span *= radix as u64;
            per_limb += 1;
        }
        let mut m: Mag = vec![0];
        for chunk in digits.chunks(per_limb) {
            let (mut scale, mut value) = (1u64, 0u64);
            for &digit in chunk {
                scale *= radix as u64;
                value = value * radix as u64 + digit.min(radix - 1) as u64;
            }
            // `m * scale + value`, in place.
            let mut carry = value;
            for limb in m.iter_mut() {
                let t = *limb as u64 * scale + carry;
                *limb = (t % BASE) as u32;
                carry = t / BASE;
            }
            if carry > 0 {
                m.push(carry as u32);
            }
            if m.len() > MAX_LIMBS {
                return None;
            }
        }
        Some(m)
    }

    /// How many bits the magnitude takes: 0 for zero.
    pub(super) fn mag_bits(m: &[u32]) -> usize {
        // 2^30 is the largest power of two a limb's remainder can carry without overflow.
        const CHUNK_BITS: usize = 30;
        let mut rest = trim(m.to_vec());
        let mut bits = 0;
        loop {
            if let Some(small) = mag_to_u128(&rest) {
                return bits + (u128::BITS - small.leading_zeros()) as usize;
            }
            rest = mag_divrem_small(&rest, 1 << CHUNK_BITS).0;
            bits += CHUNK_BITS;
        }
    }

    pub(super) fn mag_pow10(n: u32) -> Option<Mag> {
        let zero_limbs = n as usize / BASE_DIGITS;
        if zero_limbs >= MAX_LIMBS {
            return None;
        }
        let mut m = vec![0u32; zero_limbs];
        m.push(10u32.pow(n % BASE_DIGITS as u32));
        Some(m)
    }
}

use limbs::{
    Mag, mag_add, mag_bits, mag_cmp, mag_divrem, mag_from_digits, mag_from_u128, mag_is_zero,
    mag_mul, mag_pow10, mag_sub, mag_to_u128, trim,
};

/// An integer of any size. Small values stay in a machine word.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Int(Repr);

#[derive(Clone, PartialEq, Eq, Hash)]
enum Repr {
    Small(i64),
    /// Only for values outside `i64`, so that equal integers have equal representations.
    Big(Arc<Big>),
}

#[derive(PartialEq, Eq, Hash)]
struct Big {
    negative: bool,
    /// Base 10^9, least significant limb first, no leading zero limb.
    mag: Mag,
}

impl Int {
    pub const ZERO: Int = Int(Repr::Small(0));
    pub const ONE: Int = Int(Repr::Small(1));

    fn parts(&self) -> (bool, Mag) {
        match &self.0 {
            Repr::Small(n) => (*n < 0, mag_from_u128(n.unsigned_abs() as u128)),
            Repr::Big(b) => (b.negative, b.mag.clone()),
        }
    }

    fn from_parts(negative: bool, mag: Mag) -> Option<Int> {
        let mag = trim(mag);
        if mag.len() > MAX_LIMBS {
            return None;
        }
        if let Some(n) = mag_to_u128(&mag).and_then(|n| i128::try_from(n).ok()) {
            let signed = if negative { n.saturating_neg() } else { n };
            if let Ok(small) = i64::try_from(signed) {
                return Some(Int(Repr::Small(small)));
            }
        }
        Some(Int(Repr::Big(Arc::new(Big { negative, mag }))))
    }

    fn from_i128(n: i128) -> Int {
        match i64::try_from(n) {
            Ok(small) => Int(Repr::Small(small)),
            Err(_) => Int(Repr::Big(Arc::new(Big {
                negative: n < 0,
                mag: mag_from_u128(n.unsigned_abs()),
            }))),
        }
    }

    /// Reads an optional sign and decimal digits. Anything else is `None`.
    pub fn parse(text: &str) -> Option<Int> {
        let (negative, digits) = match text.as_bytes().split_first() {
            Some((b'-', rest)) => (true, rest),
            Some((b'+', rest)) => (false, rest),
            _ => (false, text.as_bytes()),
        };
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        // Zeros in front add nothing, so they are no part of how long the number is.
        let zeros = digits.iter().take_while(|&&digit| digit == b'0').count();
        let digits = digits.get(zeros..).unwrap_or_default();
        if digits.len() / BASE_DIGITS >= MAX_LIMBS {
            return None;
        }
        let mag = digits
            .rchunks(BASE_DIGITS)
            .map(|chunk| {
                // At most nine digits, so the limb stays below `BASE`.
                chunk.iter().fold(0u32, |limb, digit| {
                    limb.saturating_mul(10).saturating_add(u32::from(digit.saturating_sub(b'0')))
                })
            })
            .collect();
        Int::from_parts(negative, mag)
    }

    /// The integer that `digits` write in `radix`, the most significant first: each digit is
    /// below the radix, which is 2 to 36. The error is more digits than an integer may have.
    pub fn from_digits(digits: &[u32], radix: u32) -> Result<Int, MathError> {
        mag_from_digits(digits, radix)
            .and_then(|mag| Int::from_parts(false, mag))
            .ok_or(MathError::TooLarge)
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self.0 {
            Repr::Small(n) => Some(n),
            Repr::Big(_) => None,
        }
    }

    /// The value as an index or a count, when it is one.
    pub fn as_usize(&self) -> Option<usize> {
        self.as_i64().and_then(|n| usize::try_from(n).ok())
    }

    pub fn is_zero(&self) -> bool {
        matches!(self.0, Repr::Small(0))
    }

    pub fn is_negative(&self) -> bool {
        match &self.0 {
            Repr::Small(n) => *n < 0,
            Repr::Big(b) => b.negative,
        }
    }

    pub fn to_f64(&self) -> f64 {
        match &self.0 {
            Repr::Small(n) => *n as f64,
            Repr::Big(b) => {
                let fallback = if b.negative { f64::NEG_INFINITY } else { f64::INFINITY };
                self.to_string().parse().unwrap_or(fallback)
            }
        }
    }

    /// The integer part of a float. `None` for NaN and the infinities.
    pub fn from_f64(f: f64) -> Option<Int> {
        if !f.is_finite() {
            return None;
        }
        let whole = f.trunc();
        if whole.abs() < 9.0e18 {
            return Some(Int(Repr::Small(whole as i64)));
        }
        Int::parse(&format!("{whole:.0}"))
    }

    /// Ruby's `Integer#size`: the bytes the magnitude takes, and a machine word's eight for
    /// any integer that fits in one.
    pub fn byte_size(&self) -> usize {
        match &self.0 {
            Repr::Small(_) => 8,
            Repr::Big(b) => mag_bits(&b.mag).div_ceil(8).max(8),
        }
    }

    pub fn neg(&self) -> Int {
        match &self.0 {
            Repr::Small(n) => Int::from_i128(i128::from(*n).saturating_neg()),
            Repr::Big(b) => {
                Int::from_parts(!b.negative, b.mag.clone()).unwrap_or_else(|| self.clone())
            }
        }
    }

    pub fn abs(&self) -> Int {
        if self.is_negative() { self.neg() } else { self.clone() }
    }

    pub fn add(&self, rhs: &Int) -> Result<Int, MathError> {
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &rhs.0) {
            return Ok(Int::from_i128(i128::from(*a).saturating_add(i128::from(*b))));
        }
        let (an, am) = self.parts();
        let (bn, bm) = rhs.parts();
        let sum = if an == bn {
            Int::from_parts(an, mag_add(&am, &bm))
        } else if mag_cmp(&am, &bm) == Ordering::Less {
            Int::from_parts(bn, mag_sub(&bm, &am))
        } else {
            Int::from_parts(an, mag_sub(&am, &bm))
        };
        sum.ok_or(MathError::TooLarge)
    }

    pub fn sub(&self, rhs: &Int) -> Result<Int, MathError> {
        self.add(&rhs.neg())
    }

    pub fn mul(&self, rhs: &Int) -> Result<Int, MathError> {
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &rhs.0) {
            return Ok(Int::from_i128(i128::from(*a).saturating_mul(i128::from(*b))));
        }
        let (an, am) = self.parts();
        let (bn, bm) = rhs.parts();
        if am.len().saturating_add(bm.len()) > MAX_LIMBS.saturating_add(1) {
            return Err(MathError::TooLarge);
        }
        Int::from_parts(an != bn, mag_mul(&am, &bm)).ok_or(MathError::TooLarge)
    }

    /// Quotient rounded toward negative infinity and the remainder that goes with it, which
    /// has the sign of the divisor. This is Ruby's `divmod`.
    pub fn div_mod_floor(&self, rhs: &Int) -> Result<(Int, Int), MathError> {
        if rhs.is_zero() {
            return Err(MathError::DividedByZero);
        }
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &rhs.0) {
            let (a, b) = (*a as i128, *b as i128);
            return Ok((Int::from_i128(a.div_euclid(b).saturating_sub(correction(a, b))), {
                let r = a.rem_euclid(b);
                Int::from_i128(if r != 0 && b < 0 { r.saturating_add(b) } else { r })
            }));
        }
        let (an, am) = self.parts();
        let (bn, bm) = rhs.parts();
        let (q, r) = mag_divrem(&am, &bm);
        let exact = mag_is_zero(&r);
        let quotient = Int::from_parts(an != bn, q).ok_or(MathError::TooLarge)?;
        if exact {
            return Ok((quotient, Int::ZERO));
        }
        // Truncation rounded toward zero. Floor differs when the signs differ.
        let remainder = Int::from_parts(an, r).ok_or(MathError::TooLarge)?;
        if an != bn {
            Ok((quotient.sub(&Int::ONE)?, remainder.add(rhs)?))
        } else {
            Ok((quotient, remainder))
        }
    }

    /// `10^n`.
    pub fn pow10(n: u32) -> Result<Int, MathError> {
        mag_pow10(n).and_then(|m| Int::from_parts(false, m)).ok_or(MathError::TooLarge)
    }

    /// `2^n`.
    pub fn pow2(n: usize) -> Result<Int, MathError> {
        // A limb holds just under thirty bits, so more than this many cannot fit.
        if n / 29 > MAX_LIMBS {
            return Err(MathError::TooLarge);
        }
        let chunk = Int::from(1i64 << 30);
        let mut power = Int::from(1i64 << (n % 30));
        for _ in 0..n / 30 {
            power = power.mul(&chunk)?;
        }
        Ok(power)
    }

    /// The bits the magnitude takes, none for zero.
    fn bit_length(&self) -> usize {
        match &self.0 {
            Repr::Small(n) => {
                let unused = n.unsigned_abs().leading_zeros();
                usize::try_from(u64::BITS.saturating_sub(unused)).unwrap_or(0)
            }
            Repr::Big(b) => mag_bits(&b.mag),
        }
    }

    /// The integer times `2^bits`, or divided by `2^-bits` and cut toward negative infinity.
    fn shifted(&self, bits: i64) -> Result<Int, MathError> {
        let by = usize::try_from(bits.unsigned_abs()).unwrap_or(usize::MAX);
        if bits < 0 { self.shift_right(by) } else { self.shift_left(by) }
    }

    /// More bits than the magnitude has: four for each decimal digit.
    fn bit_bound(&self) -> usize {
        usize::try_from(self.digits()).unwrap_or(usize::MAX).saturating_mul(4)
    }

    /// Ruby's `>>`: the integer divided by `2^bits`, rounded toward negative infinity.
    pub fn shift_right(&self, bits: usize) -> Result<Int, MathError> {
        if bits >= self.bit_bound() {
            return Ok(if self.is_negative() { Int::from(-1i64) } else { Int::ZERO });
        }
        Ok(self.div_mod_floor(&Int::pow2(bits)?)?.0)
    }

    /// Ruby's `<<`: the integer times `2^bits`.
    pub fn shift_left(&self, bits: usize) -> Result<Int, MathError> {
        self.mul(&Int::pow2(bits)?)
    }

    /// The lowest `bits` bits of the integer's two's complement, as Ruby's `&` with a mask of
    /// that many ones gives them. For a negative integer that is `2^bits` plus the integer.
    pub fn low_bits(&self, bits: usize) -> Result<Int, MathError> {
        if !self.is_negative() && bits >= self.bit_bound() {
            return Ok(self.clone());
        }
        Ok(self.div_mod_floor(&Int::pow2(bits)?)?.1)
    }

    fn digits(&self) -> u32 {
        match &self.0 {
            Repr::Small(n) => n.unsigned_abs().checked_ilog10().map_or(1, |d| d.saturating_add(1)),
            Repr::Big(b) => {
                let top = b.mag.last().copied().unwrap_or(0);
                let top_digits = top.checked_ilog10().map_or(1, |d| d.saturating_add(1));
                let below = b.mag.len().saturating_sub(1).saturating_mul(BASE_DIGITS);
                u32::try_from(below).unwrap_or(u32::MAX).saturating_add(top_digits)
            }
        }
    }
}

/// What Euclidean division must lose to become floor division: one, when the divisor is
/// negative and the division is not exact.
fn correction(a: i128, b: i128) -> i128 {
    if b < 0 && a.rem_euclid(b) != 0 { 1 } else { 0 }
}

impl From<i64> for Int {
    fn from(n: i64) -> Int {
        Int(Repr::Small(n))
    }
}

impl From<i32> for Int {
    fn from(n: i32) -> Int {
        Int(Repr::Small(i64::from(n)))
    }
}

impl From<u64> for Int {
    fn from(n: u64) -> Int {
        Int::from_i128(i128::from(n))
    }
}

impl From<usize> for Int {
    fn from(n: usize) -> Int {
        Int::from_i128(n as i128)
    }
}

impl Ord for Int {
    fn cmp(&self, other: &Int) -> Ordering {
        match (&self.0, &other.0) {
            (Repr::Small(a), Repr::Small(b)) => a.cmp(b),
            (Repr::Small(_), Repr::Big(b)) => {
                if b.negative {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Repr::Big(a), Repr::Small(_)) => {
                if a.negative {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (Repr::Big(a), Repr::Big(b)) => match (a.negative, b.negative) {
                (false, true) => Ordering::Greater,
                (true, false) => Ordering::Less,
                (false, false) => mag_cmp(&a.mag, &b.mag),
                (true, true) => mag_cmp(&b.mag, &a.mag),
            },
        }
    }
}

impl PartialOrd for Int {
    fn partial_cmp(&self, other: &Int) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Int {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Repr::Small(n) => write!(f, "{n}"),
            Repr::Big(b) => {
                if b.negative {
                    f.write_str("-")?;
                }
                let mut limbs = b.mag.iter().rev();
                if let Some(top) = limbs.next() {
                    write!(f, "{top}")?;
                }
                limbs.try_for_each(|limb| write!(f, "{limb:09}"))
            }
        }
    }
}

impl fmt::Debug for Int {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// An exact decimal, Ruby's finite `BigDecimal`: `mantissa / 10^scale`, and the sign of a zero.
#[derive(Clone, Debug)]
pub struct Decimal {
    mantissa: Int,
    scale: u32,
    /// Whether a zero is `-0`. Ruby's BigDecimal keeps the sign of a zero and hands it to the
    /// float it becomes, which is why `{{ 0 | times: -2.5 }}` prints `-0.0`. False for every
    /// other number.
    negative_zero: bool,
}

impl Decimal {
    fn new(mantissa: Int, scale: u32) -> Decimal {
        Decimal { mantissa, scale, negative_zero: false }
    }

    /// A result whose sign is known apart from its digits, so that a zero keeps it.
    fn signed(mantissa: Int, scale: u32, negative: bool) -> Decimal {
        let negative_zero = negative && mantissa.is_zero();
        Decimal { mantissa, scale, negative_zero }
    }

    fn zero(negative: bool) -> Decimal {
        Decimal::signed(Int::ZERO, 0, negative)
    }

    /// Whether `text` is `-?digits.digits`, the only text Liquid treats as a decimal.
    pub fn is_decimal(text: &[u8]) -> bool {
        let unsigned = text.strip_prefix(b"-").unwrap_or(text);
        let mut parts = unsigned.splitn(2, |&byte| byte == b'.');
        let all_digits = |part: Option<&[u8]>| {
            part.is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
        };
        all_digits(parts.next()) && all_digits(parts.next())
    }

    /// Reads `-?digits.digits`. `None` for any other text, and for a number too long to hold.
    pub fn parse(text: &str) -> Option<Decimal> {
        if !Decimal::is_decimal(text.as_bytes()) {
            return None;
        }
        let negative = text.starts_with('-');
        let (whole, fraction) = text.strip_prefix('-').unwrap_or(text).split_once('.')?;
        let magnitude = Int::parse(&format!("{whole}{fraction}"))?;
        let mantissa = if negative { magnitude.neg() } else { magnitude };
        Some(Decimal::signed(mantissa, u32::try_from(fraction.len()).ok()?, negative))
    }

    /// The decimal a float prints as, which is how Ruby's `BigDecimal(float.to_s)` reads it.
    /// `None` for NaN and the infinities.
    pub fn from_f64(f: f64) -> Option<Decimal> {
        Decimal::printed(f, usize::MAX)
    }

    /// The decimal a Float becomes when Ruby computes it with a BigDecimal: the digits it
    /// prints, of which BigDecimal keeps sixteen and drops the seventeenth unrounded.
    /// `None` for NaN and the infinities.
    fn from_float_operand(f: f64) -> Option<Decimal> {
        Decimal::printed(f, 16)
    }

    /// The first `most_digits` of the digits `f` prints as.
    fn printed(f: f64, most_digits: usize) -> Option<Decimal> {
        if !f.is_finite() {
            return None;
        }
        if f == 0.0 {
            return Some(Decimal::zero(f.is_sign_negative()));
        }
        let (mut digits, exponent) = float_digits(f);
        digits.truncate(most_digits);
        let magnitude = Int::parse(&digits)?;
        let mantissa = if f < 0.0 { magnitude.neg() } else { magnitude };
        // The digits after the first are a fraction of that many places.
        let fraction_digits = i32::try_from(digits.len()).ok()?.saturating_sub(1);
        let scale = fraction_digits.saturating_sub(exponent);
        if scale >= 0 {
            Some(Decimal::new(mantissa, scale.unsigned_abs()))
        } else {
            let shifted = mantissa.mul(&Int::pow10(scale.unsigned_abs()).ok()?).ok()?;
            Some(Decimal::new(shifted, 0))
        }
    }

    pub fn from_int(n: &Int) -> Decimal {
        Decimal::new(n.clone(), 0)
    }

    /// `n * 2^power`, which is exact: a half is five tenths, so each halving is one more
    /// decimal place.
    fn binary(n: &Int, power: i64) -> Result<Decimal, MathError> {
        if power >= 0 {
            return Ok(Decimal::new(n.shifted(power)?, 0));
        }
        let places = u32::try_from(power.unsigned_abs()).map_err(|_| MathError::TooLarge)?;
        let fives = Int::pow10(places)?.shifted(power)?;
        Ok(Decimal::new(n.mul(&fives)?, places))
    }

    /// The value a finite float has, to its last binary place.
    fn exact(f: f64) -> Result<Decimal, MathError> {
        let (mantissa, exponent) = float_parts(f);
        let magnitude = Int::from(mantissa);
        Decimal::binary(&if f < 0.0 { magnitude.neg() } else { magnitude }, i64::from(exponent))
    }

    /// The nearest float, as Ruby's `BigDecimal#to_f` gives it: an infinity for a number too
    /// large, and a zero with the number's sign for one too small.
    pub fn to_f64(&self) -> f64 {
        if self.is_zero() {
            return if self.negative_zero { -0.0 } else { 0.0 };
        }
        format!("{}e-{}", self.mantissa, self.scale).parse().unwrap_or(f64::NAN)
    }

    pub fn is_zero(&self) -> bool {
        self.mantissa.is_zero()
    }

    fn rescaled(&self, scale: u32) -> Result<Int, MathError> {
        self.mantissa.mul(&Int::pow10(scale.saturating_sub(self.scale))?)
    }

    fn aligned(&self, rhs: &Decimal) -> Result<(Int, Int, u32), MathError> {
        let scale = self.scale.max(rhs.scale);
        Ok((self.rescaled(scale)?, rhs.rescaled(scale)?, scale))
    }

    /// The sum. It is `-0` only when both numbers are.
    pub fn add(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        let (a, b, scale) = self.aligned(rhs)?;
        Ok(Decimal::signed(a.add(&b)?, scale, self.negative_zero && rhs.negative_zero))
    }

    pub fn sub(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        self.add(&rhs.neg())
    }

    /// The product. A zero has the sign the signs of the two numbers give it.
    pub fn mul(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        let scale = self.scale.checked_add(rhs.scale).ok_or(MathError::TooLarge)?;
        let negative = self.is_negative() != rhs.is_negative();
        Ok(Decimal::signed(self.mantissa.mul(&rhs.mantissa)?, scale, negative))
    }

    /// The quotient, cut off forty digits beyond what the operands hold. A zero has the sign
    /// the signs of the two numbers give it. What a division by zero gives is
    /// [`Number::div`]'s to say, since no decimal can hold it.
    pub fn div(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        if rhs.is_zero() {
            return Err(MathError::DividedByZero);
        }
        let negative = self.is_negative() != rhs.is_negative();
        let (a, b, _) = self.aligned(rhs)?;
        let extra = DIVISION_DIGITS.saturating_add(b.digits().saturating_sub(a.digits()));
        let numerator = a.abs().mul(&Int::pow10(extra)?)?;
        let (quotient, _) = numerator.div_mod_floor(&b.abs())?;
        let quotient = if negative { quotient.neg() } else { quotient };
        Ok(Decimal::signed(quotient, extra, negative))
    }

    /// The remainder with the sign of the divisor, as Ruby's `%` gives it. A zero is handed
    /// back as it is, with its sign, and any other number that divides evenly leaves `0`.
    pub fn modulo(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        if rhs.is_zero() {
            return Err(MathError::DividedByZero);
        }
        if self.is_zero() {
            return Ok(self.clone());
        }
        let (a, b, scale) = self.aligned(rhs)?;
        let (_, remainder) = a.div_mod_floor(&b)?;
        Ok(Decimal::new(remainder, scale))
    }

    pub fn compare(&self, rhs: &Decimal) -> Ordering {
        match self.aligned(rhs) {
            Ok((a, b, _)) => a.cmp(&b),
            // Only a number too long to align gets here, and its sign and length decide.
            Err(_) => self.to_f64().total_cmp(&rhs.to_f64()),
        }
    }

    pub fn neg(&self) -> Decimal {
        Decimal {
            mantissa: self.mantissa.neg(),
            scale: self.scale,
            negative_zero: self.is_zero() && !self.negative_zero,
        }
    }

    pub fn abs(&self) -> Decimal {
        Decimal::new(self.mantissa.abs(), self.scale)
    }

    /// Whether the number has a minus sign, which `-0` has too.
    pub fn is_negative(&self) -> bool {
        self.mantissa.is_negative() || self.negative_zero
    }

    pub fn floor(&self) -> Result<Int, MathError> {
        Ok(self.mantissa.div_mod_floor(&Int::pow10(self.scale)?)?.0)
    }

    pub fn ceil(&self) -> Result<Int, MathError> {
        Ok(self.neg().floor()?.neg())
    }

    /// The integer part, Ruby's `to_i`.
    pub fn truncate(&self) -> Result<Int, MathError> {
        if self.is_negative() { self.ceil() } else { self.floor() }
    }

    /// Rounds half away from zero, BigDecimal's default, to `places` decimal places. Negative
    /// places round to tens, hundreds and so on. A result of zero keeps the number's sign.
    ///
    /// The work is bounded by the digits the number has, whatever `places` is.
    pub fn round(&self, places: i32) -> Result<Decimal, MathError> {
        let places = i64::from(places);
        let scale = i64::from(self.scale);
        if places >= scale {
            return Ok(self.clone());
        }
        let negative = self.is_negative();
        let kept_scale = u32::try_from(places).unwrap_or(0);
        let drop = scale.saturating_sub(places);
        // Dropping more digits than the number has leaves less than half a unit.
        let Some(drop) = u32::try_from(drop).ok().filter(|&drop| drop <= self.mantissa.digits())
        else {
            return Ok(Decimal::signed(Int::ZERO, kept_scale, negative));
        };
        let unit = Int::pow10(drop)?;
        let half = unit.div_mod_floor(&Int::from(2i64))?.0;
        let units = self.mantissa.abs().add(&half)?.div_mod_floor(&unit)?.0;
        let magnitude = match u32::try_from(places.saturating_neg()) {
            // Below zero places the units are tens or more. There are fewer of those zeros
            // than digits dropped.
            Ok(zeros) if zeros > 0 => units.mul(&Int::pow10(zeros)?)?,
            _ => units,
        };
        let rounded = if negative { magnitude.neg() } else { magnitude };
        Ok(Decimal::signed(rounded, kept_scale, negative))
    }
}

/// What Ruby's BigDecimal holds when it holds no number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonFinite {
    NaN,
    Infinity,
    NegativeInfinity,
}

impl NonFinite {
    fn infinity(negative: bool) -> NonFinite {
        if negative { NonFinite::NegativeInfinity } else { NonFinite::Infinity }
    }

    /// Which of the three a float that is not finite is.
    fn of(f: f64) -> NonFinite {
        if f.is_nan() { NonFinite::NaN } else { NonFinite::infinity(f < 0.0) }
    }

    fn is_negative(self) -> bool {
        self == NonFinite::NegativeInfinity
    }

    fn neg(self) -> NonFinite {
        match self {
            NonFinite::NaN => NonFinite::NaN,
            NonFinite::Infinity => NonFinite::NegativeInfinity,
            NonFinite::NegativeInfinity => NonFinite::Infinity,
        }
    }

    pub fn to_f64(self) -> f64 {
        match self {
            NonFinite::NaN => f64::NAN,
            NonFinite::Infinity => f64::INFINITY,
            NonFinite::NegativeInfinity => f64::NEG_INFINITY,
        }
    }
}

/// What a math filter computes with: Ruby's Integer, Ruby's BigDecimal, which is a decimal, an
/// infinity or NaN, or Ruby's Float.
///
/// Liquid makes a BigDecimal of every float it is handed, so a `Float` is here only when an
/// object's `to_number` answered with one. Two integers compute as integers. A Float computes
/// as a Float with an integer or with another Float. Anything else computes as BigDecimals.
///
/// A host matches it with a wildcard arm: a kind of number may be added.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Number {
    Int(Int),
    Decimal(Decimal),
    NonFinite(NonFinite),
    Float(f64),
}

use NonFinite::NaN;

impl Number {
    /// The BigDecimal Liquid makes of a float.
    pub fn from_f64(f: f64) -> Number {
        match Decimal::from_f64(f) {
            Some(decimal) => Number::Decimal(decimal),
            None => Number::NonFinite(NonFinite::of(f)),
        }
    }

    pub fn to_f64(&self) -> f64 {
        match self {
            Number::Int(n) => n.to_f64(),
            Number::Decimal(d) => d.to_f64(),
            Number::NonFinite(n) => n.to_f64(),
            Number::Float(f) => *f,
        }
    }

    pub fn is_int(&self) -> bool {
        matches!(self, Number::Int(_))
    }

    /// The number as a BigDecimal, which an integer becomes when the other operand is one.
    fn big(&self) -> Result<Decimal, NonFinite> {
        match self {
            Number::Int(n) => Ok(Decimal::from_int(n)),
            Number::Decimal(d) => Ok(d.clone()),
            Number::NonFinite(n) => Err(*n),
            Number::Float(f) => Decimal::from_float_operand(*f).ok_or(NonFinite::of(*f)),
        }
    }

    /// Both sides as Floats, when that is how Ruby computes them: one is a Float, and the
    /// other is a Float or an integer, which becomes the nearest Float or an infinity.
    fn floats(&self, rhs: &Number) -> Option<(f64, f64)> {
        match (self, rhs) {
            (Number::Float(a), Number::Float(b)) => Some((*a, *b)),
            (Number::Float(a), Number::Int(b)) => Some((*a, b.to_f64())),
            (Number::Int(a), Number::Float(b)) => Some((a.to_f64(), *b)),
            _ => None,
        }
    }

    pub fn add(&self, rhs: &Number) -> Result<Number, MathError> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return a.add(b).map(Number::Int);
        }
        if let Some((a, b)) = self.floats(rhs) {
            return Ok(Number::Float(a + b));
        }
        Number::sum(self.big(), rhs.big())
    }

    /// The difference. Between BigDecimals it is the sum with the other sign, of a zero too:
    /// `-0.0` minus the integer `0` is `-0.0`, since the integer is `+0` before it is taken away.
    pub fn sub(&self, rhs: &Number) -> Result<Number, MathError> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return a.sub(b).map(Number::Int);
        }
        if let Some((a, b)) = self.floats(rhs) {
            return Ok(Number::Float(a - b));
        }
        let negated = match rhs.big() {
            Ok(decimal) => Ok(decimal.neg()),
            Err(non_finite) => Err(non_finite.neg()),
        };
        Number::sum(self.big(), negated)
    }

    fn sum(
        a: Result<Decimal, NonFinite>,
        b: Result<Decimal, NonFinite>,
    ) -> Result<Number, MathError> {
        Ok(match (a, b) {
            (Ok(a), Ok(b)) => Number::Decimal(a.add(&b)?),
            (Err(NaN), _) | (_, Err(NaN)) => Number::NonFinite(NaN),
            // Two infinities add up only when they point the same way.
            (Err(a), Err(b)) => Number::NonFinite(if a == b { a } else { NaN }),
            (Err(infinity), Ok(_)) | (Ok(_), Err(infinity)) => Number::NonFinite(infinity),
        })
    }

    pub fn mul(&self, rhs: &Number) -> Result<Number, MathError> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return a.mul(b).map(Number::Int);
        }
        if let Some((a, b)) = self.floats(rhs) {
            return Ok(Number::Float(a * b));
        }
        Ok(match (self.big(), rhs.big()) {
            (Ok(a), Ok(b)) => Number::Decimal(a.mul(&b)?),
            (Err(NaN), _) | (_, Err(NaN)) => Number::NonFinite(NaN),
            (Err(a), Err(b)) => infinity(a.is_negative() != b.is_negative()),
            (Err(_), Ok(zero)) | (Ok(zero), Err(_)) if zero.is_zero() => Number::NonFinite(NaN),
            (Err(a), Ok(b)) | (Ok(b), Err(a)) => infinity(a.is_negative() != b.is_negative()),
        })
    }

    /// Two integers divide as integers, rounding toward negative infinity, and only there does
    /// a zero divisor fail. A BigDecimal or a Float divided by zero is an infinity, or NaN when
    /// it is zero itself.
    pub fn div(&self, rhs: &Number) -> Result<Number, MathError> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return a.div_mod_floor(b).map(|(quotient, _)| Number::Int(quotient));
        }
        if let Some((a, b)) = self.floats(rhs) {
            return Ok(Number::Float(a / b));
        }
        Ok(match (self.big(), rhs.big()) {
            (Err(NaN), _) | (_, Err(NaN)) | (Err(_), Err(_)) => Number::NonFinite(NaN),
            (Err(a), Ok(b)) => infinity(a.is_negative() != b.is_negative()),
            (Ok(a), Err(b)) => Number::Decimal(Decimal::zero(a.is_negative() != b.is_negative())),
            (Ok(a), Ok(b)) if b.is_zero() && a.is_zero() => Number::NonFinite(NaN),
            (Ok(a), Ok(b)) if b.is_zero() => infinity(a.is_negative() != b.is_negative()),
            (Ok(a), Ok(b)) => Number::Decimal(a.div(&b)?),
        })
    }

    /// The remainder with the sign of the divisor. A zero divisor fails for BigDecimals and
    /// Floats too, unlike in [`Number::div`]. Between BigDecimals NaN has its say first, and
    /// between Floats only a divisor that is NaN does.
    pub fn modulo(&self, rhs: &Number) -> Result<Number, MathError> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return a.div_mod_floor(b).map(|(_, remainder)| Number::Int(remainder));
        }
        if let Some((a, b)) = self.floats(rhs) {
            return float_modulo(a, b).map(Number::Float);
        }
        Ok(match (self.big(), rhs.big()) {
            (Err(NaN), _) | (_, Err(NaN)) | (Err(_), Err(_)) => Number::NonFinite(NaN),
            (_, Ok(zero)) if zero.is_zero() => return Err(MathError::DividedByZero),
            (Err(_), Ok(_)) => Number::NonFinite(NaN),
            // An infinity goes into a number on its own side zero times, and into one on the
            // other side minus one time, which leaves the infinity itself.
            (Ok(a), Err(b)) if a.is_zero() || a.is_negative() == b.is_negative() => {
                Number::Decimal(a)
            }
            (Ok(_), Err(b)) => Number::NonFinite(b),
            (Ok(a), Ok(b)) => Number::Decimal(a.modulo(&b)?),
        })
    }

    pub fn abs(&self) -> Number {
        match self {
            Number::Int(n) => Number::Int(n.abs()),
            Number::Decimal(d) => Number::Decimal(d.abs()),
            Number::NonFinite(NaN) => Number::NonFinite(NaN),
            Number::NonFinite(_) => Number::NonFinite(NonFinite::Infinity),
            Number::Float(f) => Number::Float(f.abs()),
        }
    }

    /// `None` when one side is NaN. A Float and an integer compare by their exact values.
    pub fn compare(&self, rhs: &Number) -> Option<Ordering> {
        match (self, rhs) {
            (Number::Int(a), Number::Int(b)) => return Some(a.cmp(b)),
            (Number::Float(a), Number::Float(b)) => return a.partial_cmp(b),
            (Number::Int(a), Number::Float(b)) => return compare_int_float(a, *b),
            (Number::Float(a), Number::Int(b)) => {
                return compare_int_float(b, *a).map(Ordering::reverse);
            }
            _ => {}
        }
        match (self.big(), rhs.big()) {
            (Err(NaN), _) | (_, Err(NaN)) => None,
            (Ok(a), Ok(b)) => Some(a.compare(&b)),
            (Err(a), Err(b)) => Some(b.is_negative().cmp(&a.is_negative())),
            (Err(a), Ok(_)) => {
                Some(if a.is_negative() { Ordering::Less } else { Ordering::Greater })
            }
            (Ok(_), Err(b)) => {
                Some(if b.is_negative() { Ordering::Greater } else { Ordering::Less })
            }
        }
    }

    /// NaN and the infinities have no floor, and the error says which of them it was.
    pub fn floor(&self) -> Result<Int, MathError> {
        match self {
            Number::Int(n) => Ok(n.clone()),
            Number::Decimal(d) => d.floor(),
            Number::NonFinite(n) => Err(MathError::NotFinite(*n)),
            Number::Float(f) => whole_float(f.floor()),
        }
    }

    pub fn ceil(&self) -> Result<Int, MathError> {
        match self {
            Number::Int(n) => Ok(n.clone()),
            Number::Decimal(d) => d.ceil(),
            Number::NonFinite(n) => Err(MathError::NotFinite(*n)),
            Number::Float(f) => whole_float(f.ceil()),
        }
    }

    /// The integer part, Ruby's `to_i`.
    pub fn truncate(&self) -> Result<Int, MathError> {
        match self {
            Number::Int(n) => Ok(n.clone()),
            Number::Decimal(d) => d.truncate(),
            Number::NonFinite(n) => Err(MathError::NotFinite(*n)),
            Number::Float(f) => whole_float(*f),
        }
    }

    /// Ruby's `round(places)`, half away from zero. An integer stays an integer. A BigDecimal
    /// or a Float stays one from one place up, and below that becomes the integer it rounds
    /// to, which NaN and the infinities do not have.
    pub fn round(&self, places: i32) -> Result<Number, MathError> {
        match self {
            Number::Float(f) => round_float(*f, places),
            Number::Int(n) if places >= 0 => Ok(Number::Int(n.clone())),
            Number::Int(n) => Decimal::from_int(n).round(places)?.floor().map(Number::Int),
            Number::Decimal(d) if places >= 1 => d.round(places).map(Number::Decimal),
            Number::Decimal(d) => d.round(places)?.floor().map(Number::Int),
            Number::NonFinite(n) if places >= 1 => Ok(Number::NonFinite(*n)),
            Number::NonFinite(n) => Err(MathError::NotFinite(*n)),
        }
    }
}

fn infinity(negative: bool) -> Number {
    Number::NonFinite(NonFinite::infinity(negative))
}

/// The integer a Float without a fraction is. Ruby refuses NaN and the infinities by name.
fn whole_float(f: f64) -> Result<Int, MathError> {
    Int::from_f64(f).ok_or(MathError::FloatNotFinite(NonFinite::of(f)))
}

/// Ruby's `Float#%`: the remainder with the sign of the divisor.
fn float_modulo(x: f64, y: f64) -> Result<f64, MathError> {
    if y.is_nan() {
        return Ok(y);
    }
    if y == 0.0 {
        return Err(MathError::DividedByZero);
    }
    let remainder = if x == 0.0 || (y.is_infinite() && x.is_finite()) { x } else { x % y };
    Ok(if y * remainder < 0.0 { remainder + y } else { remainder })
}

/// Ruby's `Float#round(places)`. Below one place it is the integer the float rounds to. From
/// one place up it stays a Float, and Ruby computes it in floats: the float times `10^places`
/// is rounded and divided back, and where that product fell on the wrong side of a half it is
/// moved over, which is why `2.675 | round: 2` is 2.68 though no float is exactly 2.675.
fn round_float(f: f64, places: i32) -> Result<Number, MathError> {
    if f == 0.0 {
        return Ok(if places > 0 { Number::Float(f) } else { Number::Int(Int::ZERO) });
    }
    if places < 0 {
        // What stands after the point is cut off first, so it never tips a half.
        return Number::Int(whole_float(f)?).round(places);
    }
    if places == 0 {
        return whole_float(f.round()).map(Number::Int);
    }
    if !f.is_finite() {
        return Ok(Number::Float(f));
    }
    // Ruby brackets the decimal exponent by a third and a quarter of the binary one. Past the
    // upper bracket every place asked for is already there, and before the lower one none is.
    let exponent = binary_exponent(f);
    let (upper, lower) = if exponent > 0 {
        (exponent / 4, (exponent / 3).saturating_add(1))
    } else {
        ((exponent / 3).saturating_sub(1), exponent / 4)
    };
    if places >= 17i32.saturating_sub(upper) {
        return Ok(Number::Float(f));
    }
    if places < lower.saturating_neg() {
        return Ok(Number::Float(0.0));
    }
    if places > 14 {
        // `10^places` is no longer sure to be an exact float, and Ruby rounds a fraction.
        return round_float_exactly(f, places).map(Number::Float);
    }
    let scale = 10f64.powi(places);
    let mut scaled = (f * scale).round();
    if f > 0.0 && (scaled + 0.5) / scale <= f {
        scaled += 1.0;
    }
    if f < 0.0 && (scaled - 0.5) / scale >= f {
        scaled -= 1.0;
    }
    Ok(Number::Float(scaled / scale))
}

/// `Float#round` past fourteen places: the float's exact value is rounded half away from
/// zero, and the fraction that leaves is divided out the way Ruby's `Rational#to_f` divides.
fn round_float_exactly(f: f64, places: i32) -> Result<f64, MathError> {
    let rounded = Decimal::exact(f)?.round(places)?;
    if rounded.is_zero() {
        return Ok(0.0);
    }
    // The fraction in lowest terms: the denominator is a power of ten, so only twos and
    // fives can be taken out of it.
    let mut numerator = rounded.mantissa.abs();
    let mut left = [rounded.scale, rounded.scale];
    for (factor, left) in [2i64, 5].into_iter().zip(left.iter_mut()) {
        let factor = Int::from(factor);
        while *left > 0 {
            let (quotient, remainder) = numerator.div_mod_floor(&factor)?;
            if !remainder.is_zero() {
                break;
            }
            numerator = quotient;
            *left = left.saturating_sub(1);
        }
    }
    let [twos, fives] = left;
    let twos = usize::try_from(twos).map_err(|_| MathError::TooLarge)?;
    let fives = Int::pow10(fives)?.shifted(i64::from(fives).saturating_neg())?;
    let quotient = fraction_to_f64(&numerator, &fives.shift_left(twos)?)?;
    Ok(if f < 0.0 { -quotient } else { quotient })
}

/// Ruby's `Rational#to_f` for two positive integers without a common factor. It is not always
/// the nearest float. Two integers that are machine words become floats and divide as floats,
/// and larger ones divide as integers after the divisor is cut to its leading 64 bits and the
/// dividend brought up to 128.
fn fraction_to_f64(numerator: &Int, denominator: &Int) -> Result<f64, MathError> {
    // Ruby's machine-word integer has 62 bits, and a float holds every integer of 53.
    const WORD: i64 = 0x4000_0000_0000_0000;
    const EXACT: i64 = 0x0020_0000_0000_0000;
    let word = |n: &Int| n.as_i64().filter(|&n| n < WORD);
    match (word(numerator), word(denominator)) {
        (Some(x), Some(y)) if y < EXACT => return Ok(x as f64 / y as f64),
        (None, Some(y)) if numerator.to_f64().is_finite() => {
            return Ok(numerator.to_f64() / y as f64);
        }
        _ => {}
    }
    let bits = |n: &Int| i64::try_from(n.bit_length()).unwrap_or(i64::MAX);
    let divisor_shift = 64i64.saturating_sub(bits(denominator));
    // A dividend of up to 192 bits is left as it is, and a longer one is cut to 192.
    let dividend_shift = match 128i64.saturating_sub(bits(numerator)) {
        short if short >= 0 => short,
        long if long >= -64 => 0,
        long => long.saturating_add(64),
    };
    let (quotient, _) =
        numerator.shifted(dividend_shift)?.div_mod_floor(&denominator.shifted(divisor_shift)?)?;
    // The quotient becomes a float, and only then is it scaled back.
    let nearest = Int::from_f64(quotient.to_f64()).ok_or(MathError::TooLarge)?;
    Ok(Decimal::binary(&nearest, divisor_shift.saturating_sub(dividend_shift))?.to_f64())
}

const FRACTION: u64 = 0x000f_ffff_ffff_ffff;
const HIDDEN_BIT: u64 = 0x0010_0000_0000_0000;

/// A finite float as `mantissa * 2^exponent`, without its sign.
fn float_parts(f: f64) -> (u64, i32) {
    let bits = f.to_bits();
    let biased = i32::try_from(bits.wrapping_shr(52) & 0x7ff).unwrap_or(0);
    // A subnormal has no hidden bit.
    match biased {
        0 => (bits & FRACTION, -1074),
        _ => ((bits & FRACTION) | HIDDEN_BIT, biased.saturating_sub(1075)),
    }
}

/// The exponent C's `frexp` gives a float that is finite and not zero: the float is a
/// fraction of at least a half and less than one, times two to this power.
fn binary_exponent(f: f64) -> i32 {
    let (mantissa, exponent) = float_parts(f);
    let length = i32::try_from(u64::BITS.saturating_sub(mantissa.leading_zeros())).unwrap_or(0);
    exponent.saturating_add(length)
}

impl From<Number> for super::Value {
    /// What a math filter gives back: an integer as it is, and a BigDecimal as a float.
    fn from(number: Number) -> super::Value {
        match number {
            Number::Int(n) => super::Value::Int(n),
            other => super::Value::Float(other.to_f64()),
        }
    }
}

/// The digits Ruby's `Float#to_s` prints for a float that is finite and not zero, and the
/// power of ten of the first of them: `("125", -1)` for 0.125. The sign is left out.
///
/// They are the shortest digits that read back as the same float. When two such numbers are
/// equally short, Ruby takes the one nearer the float, and of two equally near the one whose
/// last digit is even: 999999999999996.25 prints as `999999999999996.2`. Rust agrees except in
/// that tie, where it takes the larger, so the tie is settled here.
pub fn float_digits(f: f64) -> (String, i32) {
    let scientific = format!("{:e}", f.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = even_of_a_tie(f.abs(), &digits).unwrap_or(digits);
    (digits, exponent)
}

/// The digits Ruby prints when `f` lies exactly halfway between two numbers of as many digits
/// as `shortest` that both read back as `f`. `None` when there is no such tie.
fn even_of_a_tie(f: f64, shortest: &str) -> Option<String> {
    let (mantissa, exponent) = float_parts(f);
    let shift = mantissa.trailing_zeros();
    let odd = mantissa.checked_shr(shift)?;
    // An odd number over `2^halvings` has exactly `halvings` decimal places and ends in 5. An
    // integer is never such a tie, and past 26 places the digits are more than a float's 17.
    let halvings = u32::try_from(exponent.checked_add(i32::try_from(shift).ok()?)?.checked_neg()?)
        .ok()
        .filter(|halvings| (1..=26).contains(halvings))?;
    let exact = u128::from(odd).checked_mul(5u128.checked_pow(halvings)?)?;
    if exact.to_string().len() != shortest.len().checked_add(1)? {
        return None;
    }
    let below = exact.checked_div(10)?;
    let above = below.checked_add(1)?;
    let places = i32::try_from(halvings).ok()?.checked_sub(1)?;
    let reads_back =
        |candidate: u128| format!("{candidate}e-{places}").parse::<f64>().is_ok_and(|g| g == f);
    if !reads_back(below) || !reads_back(above) {
        return None;
    }
    let even = if below.is_multiple_of(2) { below } else { above };
    Some(even.to_string()).filter(|digits| digits.len() == shortest.len())
}

/// Compares an integer with a float without casting either, so that an integer no float can
/// hold still compares correctly. `None` when the float is NaN.
pub fn compare_int_float(int: &Int, float: f64) -> Option<Ordering> {
    if float.is_nan() {
        return None;
    }
    if float.is_infinite() {
        return Some(if float > 0.0 { Ordering::Less } else { Ordering::Greater });
    }
    let whole = Int::from_f64(float)?;
    Some(int.cmp(&whole).then_with(|| {
        let fraction = float - float.trunc();
        0.0f64.partial_cmp(&fraction).unwrap_or(Ordering::Equal)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(s: &str) -> Int {
        Int::parse(s).unwrap()
    }

    #[test]
    fn integers_promote_and_come_back() {
        let big = Int::from(i64::MAX).add(&Int::ONE).unwrap();
        assert_eq!(big.to_string(), "9223372036854775808");
        assert_eq!(big.as_i64(), None);
        assert_eq!(big.sub(&Int::ONE).unwrap().as_i64(), Some(i64::MAX));
        let square =
            int("123456789012345678901234567890").mul(&int("-987654321098765432109876543210"));
        assert_eq!(
            square.unwrap().to_string(),
            "-121932631137021795226185032733622923332237463801111263526900"
        );
    }

    #[test]
    fn division_floors() {
        let pairs =
            [(7, 2, 3, 1), (-7, 2, -4, 1), (7, -2, -4, -1), (-7, -2, 3, -1), (6, -3, -2, 0)];
        for (a, b, q, r) in pairs {
            let (quotient, remainder) = Int::from(a).div_mod_floor(&Int::from(b)).unwrap();
            assert_eq!((quotient, remainder), (Int::from(q), Int::from(r)), "{a} / {b}");
        }
        let (q, r) =
            int("-100000000000000000000000000000").div_mod_floor(&int("30000000000")).unwrap();
        assert_eq!(q.to_string(), "-3333333333333333334");
        assert_eq!(r.to_string(), "20000000000");
        assert_eq!(Int::ONE.div_mod_floor(&Int::ZERO), Err(MathError::DividedByZero));
    }

    /// Division one quotient limb at a time, each found by bisection: slow, and too plain to
    /// go wrong, which is what the division in use is checked against.
    fn divrem_by_bisection(a: &[u32], b: &[u32]) -> (Mag, Mag) {
        let mut quotient = vec![0u32; a.len()];
        let mut rem: Mag = vec![0];
        for (slot, &limb) in quotient.iter_mut().zip(a).rev() {
            rem.insert(0, limb);
            rem = trim(rem);
            let (mut lo, mut hi) = (0u32, (BASE - 1) as u32);
            while lo < hi {
                let mid = lo.saturating_add(hi.saturating_sub(lo).div_ceil(2));
                if mag_cmp(&limbs::mag_mul_small(b, mid), &rem) == Ordering::Greater {
                    hi = mid.saturating_sub(1);
                } else {
                    lo = mid;
                }
            }
            rem = mag_sub(&rem, &limbs::mag_mul_small(b, lo));
            *slot = lo;
        }
        (trim(quotient), rem)
    }

    /// Numbers that repeat from run to run: a multiplicative congruential generator.
    struct Sequence(u64);

    impl Sequence {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            self.0 >> 33
        }

        /// A limb, as often one at an edge of the base as one in the middle: the corrections
        /// of long division happen at the edges.
        fn limb(&mut self) -> u32 {
            const HALF: u32 = 500_000_000;
            let edges = [0, 1, 2, HALF - 1, HALF, HALF + 1, 2 * HALF - 2, 2 * HALF - 1];
            match self.next() % 16 {
                pick @ 0..8 => edges[pick as usize],
                _ => (self.next() % BASE) as u32,
            }
        }

        fn magnitude(&mut self, limbs: usize) -> Mag {
            let mut m: Mag = (0..limbs).map(|_| self.limb()).collect();
            if m.last() == Some(&0) {
                m.push(1);
            }
            m
        }
    }

    #[test]
    fn long_division_agrees_with_bisection() {
        let mut sequence = Sequence(1);
        for round in 0..4000 {
            let divisor = sequence.magnitude(1 + round % 7);
            let dividend = sequence.magnitude(1 + (round / 7) % 13);
            let expected = if mag_cmp(&dividend, &divisor) == Ordering::Less {
                (vec![0], dividend.clone())
            } else {
                divrem_by_bisection(&dividend, &divisor)
            };
            assert_eq!(mag_divrem(&dividend, &divisor), expected, "{dividend:?} / {divisor:?}");
        }
        // The estimate that is one too many after its correction, which is put back.
        let half = (BASE / 2) as u32;
        let (dividend, divisor) = (vec![0, 0, half, half - 1], vec![1, 0, half]);
        assert_eq!(mag_divrem(&dividend, &divisor), divrem_by_bisection(&dividend, &divisor));
    }

    /// The division in use against the bisection it replaced, on the longest operands. Each
    /// is timed several times in turn and the quickest run counts, so a machine that is busy,
    /// or the tests running beside this one, slow neither answer: a limit in seconds failed
    /// the gate on a loaded machine, and would pass a division several times slower on a
    /// fast one.
    #[test]
    fn long_division_of_the_longest_numbers_is_quick() {
        let mut sequence = Sequence(7);
        let dividend = sequence.magnitude(MAX_LIMBS);
        let divisor = sequence.magnitude(MAX_LIMBS / 2);
        let (mut plain, mut quick) = (std::time::Duration::MAX, std::time::Duration::MAX);
        for _ in 0..4 {
            let started = std::time::Instant::now();
            let by_bisection = divrem_by_bisection(&dividend, &divisor);
            plain = plain.min(started.elapsed());
            for _ in 0..8 {
                let started = std::time::Instant::now();
                let (quotient, rest) = mag_divrem(&dividend, &divisor);
                quick = quick.min(started.elapsed());
                assert_eq!(mag_add(&mag_mul(&quotient, &divisor), &rest), dividend);
                assert_eq!(mag_cmp(&rest, &divisor), Ordering::Less);
                assert_eq!((quotient, rest), by_bisection);
            }
        }
        assert!(quick * 8 < plain, "{quick:?} against {plain:?} by bisection");
    }

    #[test]
    fn digits_in_any_radix_make_the_integer_their_multiplication_makes() {
        let mut sequence = Sequence(3);
        for radix in [2u32, 8, 16, 36] {
            for length in [0usize, 1, 5, 29, 30, 31, 200] {
                let digits: Vec<u32> =
                    (0..length).map(|_| (sequence.next() % u64::from(radix)) as u32).collect();
                let folded = digits.iter().try_fold(Int::ZERO, |total, &digit| {
                    total.mul(&Int::from(i64::from(radix)))?.add(&Int::from(i64::from(digit)))
                });
                assert_eq!(Int::from_digits(&digits, radix), folded, "{digits:?} in {radix}");
            }
        }
        // Past the most digits an integer may have, it is refused, however long the text.
        let ones = vec![1u32; 4_000_000];
        assert_eq!(Int::from_digits(&ones, 2), Err(MathError::TooLarge));
        let mut zeros = vec![0u32; 4_000_000];
        zeros.push(1);
        assert_eq!(Int::from_digits(&zeros, 16), Ok(Int::ONE));
        assert_eq!(Int::parse(&format!("{}7", "0".repeat(20_000))), Some(Int::from(7)));
    }

    #[test]
    fn decimals_are_exact() {
        let sum = Number::from_f64(0.1).add(&Number::from_f64(0.2)).unwrap();
        assert_eq!(sum.to_f64(), 0.3);
        let third = Number::Int(Int::ONE).div(&Number::from_f64(3.0)).unwrap();
        assert_eq!(third.to_f64(), 1.0 / 3.0);
        let rounded = Decimal::parse("2.675").unwrap().round(2).unwrap();
        assert_eq!(rounded.to_f64(), 2.68);
        assert_eq!(Decimal::parse("-2.5").unwrap().round(0).unwrap().to_f64(), -3.0);
        assert_eq!(Decimal::parse("-1.5").unwrap().floor().unwrap(), Int::from(-2));
        assert_eq!(Decimal::parse("-1.5").unwrap().ceil().unwrap(), Int::from(-1));
        let rem = Number::from_f64(-7.5).modulo(&Number::Int(Int::from(2))).unwrap();
        assert_eq!(rem.to_f64(), 0.5);
    }

    fn decimal(s: &str) -> Number {
        Number::Decimal(Decimal::parse(s).unwrap())
    }

    fn whole(n: i64) -> Number {
        Number::Int(Int::from(n))
    }

    /// The float a result becomes, as Ruby prints it: the sign of a zero shows.
    fn shown(result: Result<Number, MathError>) -> String {
        match result.map(crate::value::Value::from) {
            Ok(crate::value::Value::Float(f)) => crate::value::float_to_s(f),
            Ok(crate::value::Value::Int(n)) => n.to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_zero_keeps_the_sign_bigdecimal_gives_it() {
        let negative_zero = decimal("-0.0");
        assert_eq!(shown(whole(0).mul(&decimal("-2.5"))), "-0.0");
        assert_eq!(shown(negative_zero.mul(&whole(-1))), "0.0");
        assert_eq!(shown(negative_zero.add(&whole(0))), "0.0");
        assert_eq!(shown(negative_zero.add(&negative_zero)), "-0.0");
        assert_eq!(shown(negative_zero.sub(&whole(0))), "-0.0");
        assert_eq!(shown(whole(0).sub(&negative_zero)), "0.0");
        assert_eq!(shown(decimal("2.5").sub(&decimal("2.5"))), "0.0");
        assert_eq!(shown(decimal("0.0").div(&whole(-2))), "-0.0");
        assert_eq!(shown(whole(0).div(&whole(-2))), "0");
        assert_eq!(shown(negative_zero.modulo(&whole(3))), "-0.0");
        assert_eq!(shown(decimal("-7.5").modulo(&decimal("2.5"))), "0.0");
        assert_eq!(shown(decimal("-0.04").round(1)), "-0.0");
        assert_eq!(shown(decimal("-0.04").round(0)), "0");
        assert_eq!(shown(Ok(negative_zero.abs())), "0.0");
        assert_eq!(negative_zero.compare(&whole(0)), Some(Ordering::Equal));
        // A product too small for a float is a zero with the product's sign.
        let tiny = Number::from_f64(1e-300);
        assert_eq!(shown(tiny.mul(&Number::from_f64(-1e-300))), "-0.0");
    }

    #[test]
    fn infinities_and_nan_follow_bigdecimal() {
        let inf = || Number::from_f64(f64::INFINITY);
        let nan = || Number::from_f64(f64::NAN);
        assert_eq!(shown(decimal("1.0").div(&whole(0))), "Infinity");
        assert_eq!(shown(whole(-1).div(&decimal("0.0"))), "-Infinity");
        assert_eq!(shown(decimal("1.5").div(&decimal("-0.0"))), "-Infinity");
        assert_eq!(shown(decimal("0.0").div(&whole(0))), "NaN");
        assert_eq!(shown(inf().div(&whole(0))), "Infinity");
        assert_eq!(shown(whole(-1).div(&inf())), "-0.0");
        assert_eq!(shown(inf().div(&inf())), "NaN");
        assert_eq!(shown(inf().sub(&inf())), "NaN");
        assert_eq!(shown(inf().add(&inf())), "Infinity");
        assert_eq!(shown(whole(0).mul(&inf())), "NaN");
        assert_eq!(shown(decimal("-2.5").mul(&inf())), "-Infinity");
        assert_eq!(shown(Number::from_f64(1e300).mul(&Number::from_f64(1e300))), "Infinity");

        assert_eq!(whole(1).modulo(&decimal("0.0")).unwrap_err(), MathError::DividedByZero);
        assert_eq!(inf().modulo(&whole(0)).unwrap_err(), MathError::DividedByZero);
        assert_eq!(shown(nan().modulo(&whole(0))), "NaN");
        assert_eq!(shown(inf().modulo(&whole(2))), "NaN");
        assert_eq!(shown(whole(5).modulo(&inf())), "5.0");
        assert_eq!(shown(whole(-5).modulo(&inf())), "Infinity");
        assert_eq!(shown(decimal("-0.0").modulo(&inf())), "-0.0");

        assert_eq!(nan().compare(&whole(3)), None);
        assert_eq!(whole(3).compare(&inf()), Some(Ordering::Less));
        assert_eq!(inf().compare(&inf()), Some(Ordering::Equal));
        assert_eq!(inf().floor(), Err(MathError::NotFinite(NonFinite::Infinity)));
        assert_eq!(nan().ceil(), Err(MathError::NotFinite(NonFinite::NaN)));
        assert_eq!(shown(inf().round(2)), "Infinity");
        assert_eq!(inf().round(0).unwrap_err(), MathError::NotFinite(NonFinite::Infinity));
        assert_eq!(shown(Ok(Number::from_f64(f64::NEG_INFINITY).abs())), "Infinity");
    }

    /// What Ruby computes when one side is a Float, as an object's `to_number` may be.
    #[test]
    fn a_float_computes_as_rubys_float_does() {
        let float = Number::Float;
        let big = |digits: &str| Number::Int(int(digits));
        // With an integer or another Float the arithmetic is the machine's.
        assert_eq!(shown(float(4.6).add(&whole(-3))), "1.5999999999999996");
        assert_eq!(shown(whole(3).mul(&float(0.1))), "0.30000000000000004");
        assert_eq!(shown(whole(3).sub(&float(4.6))), "-1.5999999999999996");
        assert_eq!(shown(float(4.6).div(&whole(3))), "1.5333333333333332");
        assert_eq!(shown(float(0.1).add(&float(0.2))), "0.30000000000000004");
        assert_eq!(shown(big("9007199254740993").add(&float(0.0))), "9.007199254740992e+15");
        let huge = Number::Int(Int::pow10(400).unwrap());
        assert_eq!(shown(huge.mul(&float(0.0))), "NaN");
        assert_eq!(shown(float(0.5).sub(&huge)), "-Infinity");
        // With a BigDecimal it becomes one, of the first sixteen digits it prints.
        assert_eq!(shown(float(0.30000000000000004).sub(&decimal("0.1"))), "0.2");
        assert_eq!(
            shown(float(1.7976931348623157e308).add(&decimal("0.1"))),
            "1.797693134862315e+308"
        );
        assert_eq!(shown(decimal("0.5").mul(&float(0.12345678901234565))), "0.0617283945061728");
        assert_eq!(shown(decimal("1.0").div(&float(0.0))), "Infinity");
        assert_eq!(float(0.0).modulo(&decimal("0.0")).unwrap_err(), MathError::DividedByZero);
        assert_eq!(float(0.30000000000000004).compare(&decimal("0.3")), Some(Ordering::Equal));
        // Division by zero is an infinity, and only the remainder refuses it.
        assert_eq!(shown(float(4.6).div(&whole(0))), "Infinity");
        assert_eq!(shown(float(-4.6).div(&whole(0))), "-Infinity");
        assert_eq!(shown(float(0.0).div(&whole(0))), "NaN");
        assert_eq!(float(4.6).modulo(&whole(0)).unwrap_err(), MathError::DividedByZero);
        assert_eq!(float(f64::NAN).modulo(&whole(0)).unwrap_err(), MathError::DividedByZero);
        assert_eq!(whole(5).modulo(&float(0.0)).unwrap_err(), MathError::DividedByZero);
        assert_eq!(shown(float(5.5).modulo(&float(f64::NAN))), "NaN");
        assert_eq!(shown(float(-5.5).modulo(&float(f64::INFINITY))), "Infinity");
        assert_eq!(shown(float(5.5).modulo(&float(f64::INFINITY))), "5.5");
        assert_eq!(shown(float(f64::INFINITY).modulo(&float(5.5))), "NaN");
        assert_eq!(shown(float(-7.5).modulo(&whole(2))), "0.5");
        assert_eq!(shown(float(-6.0).modulo(&whole(2))), "-0.0");
        assert_eq!(shown(whole(7).modulo(&float(-2.0))), "-1.0");
        assert_eq!(shown(float(1e23).modulo(&float(4.6))), "4.406088045447214");
        assert_eq!(shown(Ok(float(-0.0).abs())), "0.0");
        // A Float and an integer compare by what they exactly are.
        assert_eq!(
            float(1e23).compare(&Number::Int(Int::pow10(23).unwrap())),
            Some(Ordering::Less)
        );
        assert_eq!(float(f64::NAN).compare(&whole(1)), None);
        // An integer is asked of the float itself, and refused in the Float's words.
        assert_eq!(float(1e23).ceil().unwrap().to_string(), "99999999999999991611392");
        assert_eq!(float(-4.6).floor().unwrap(), Int::from(-5i64));
        assert_eq!(
            float(f64::INFINITY).ceil().unwrap_err(),
            MathError::FloatNotFinite(NonFinite::Infinity)
        );
        assert_eq!(float(f64::NAN).floor().unwrap_err(), MathError::FloatNotFinite(NaN));
    }

    #[test]
    fn a_float_rounds_as_rubys_float_does() {
        let rounded = |f: f64, places: i32| shown(Number::Float(f).round(places));
        // No float is exactly 2.675 or 1.005, and Ruby rounds them as they are written.
        assert_eq!(rounded(2.675, 2), "2.68");
        assert_eq!(rounded(1.005, 2), "1.01");
        assert_eq!(rounded(-2.675, 2), "-2.68");
        assert_eq!(rounded(2.5, 0), "3");
        assert_eq!(rounded(-2.5, 0), "-3");
        assert_eq!(rounded(0.49999999999999994, 0), "0");
        assert_eq!(rounded(1e23, 0), "99999999999999991611392");
        // Below zero places the integer part is what rounds: 5e22 is a little under it.
        assert_eq!(rounded(1250.0, -2), "1300");
        assert_eq!(rounded(1234.5678, -2), "1200");
        assert_eq!(rounded(5e22, -23), "0");
        assert_eq!(rounded(1e23, -20), "100000000000000000000000");
        assert_eq!(rounded(1e23, i32::MIN), "0");
        // A zero keeps its sign from one place up, and what rounds to nothing loses it.
        assert_eq!(rounded(-0.0, 2), "-0.0");
        assert_eq!(rounded(-0.0, 0), "0");
        assert_eq!(rounded(-0.04, 1), "-0.0");
        assert_eq!(rounded(-1e-300, 2), "0.0");
        assert_eq!(rounded(1e300, 2), "1.0e+300");
        assert_eq!(rounded(1e300, i32::MAX), "1.0e+300");
        // Past fourteen places the exact value is rounded.
        assert_eq!(rounded(0.12345678901234565, 15), "0.123456789012346");
        assert_eq!(rounded(0.12345678901234565, 16), "0.1234567890123456");
        assert_eq!(rounded(0.12345678901234565, 17), "0.12345678901234565");
        assert_eq!(rounded(7.123456789012345, 15), "7.123456789012345");
        assert_eq!(rounded(5e-324, 323), "0.0");
        assert_eq!(rounded(5e-324, 324), "5.0e-324");
        assert_eq!(rounded(2.5e-310, 315), "2.5e-310");
        assert_eq!(rounded(1.2345e-300, 302), "1.23e-300");
        // NaN and the infinities stay from one place up, and have no integer below that.
        assert_eq!(rounded(f64::NAN, 2), "NaN");
        assert_eq!(rounded(f64::NEG_INFINITY, 3), "-Infinity");
        assert_eq!(Number::Float(f64::NAN).round(0).unwrap_err(), MathError::FloatNotFinite(NaN));
        assert_eq!(
            Number::Float(f64::INFINITY).round(-2).unwrap_err(),
            MathError::FloatNotFinite(NonFinite::Infinity)
        );
    }

    #[test]
    fn rounding_is_half_away_from_zero_and_bounded_by_the_digits() {
        assert_eq!(shown(whole(1250).round(-2)), "1300");
        assert_eq!(shown(whole(-1250).round(-2)), "-1300");
        assert_eq!(shown(whole(49).round(-2)), "0");
        assert_eq!(shown(whole(50).round(-2)), "100");
        assert_eq!(shown(whole(1234).round(7)), "1234");
        assert_eq!(shown(Number::Int(Int::pow2(70).unwrap()).round(-21)), "1000000000000000000000");
        assert_eq!(shown(Number::Int(Int::pow2(70).unwrap()).round(-22)), "0");
        assert_eq!(shown(decimal("1234.5678").round(2)), "1234.57");
        assert_eq!(shown(decimal("1234.5678").round(-1)), "1230");
        assert_eq!(shown(decimal("0.5").round(-1)), "0");
        assert_eq!(shown(decimal("5.0").round(-1)), "10");
        assert_eq!(shown(decimal("1.005").round(2)), "1.01");
        // Places no number has digits for cost nothing.
        assert_eq!(shown(whole(1234).round(i32::MIN)), "0");
        assert_eq!(shown(decimal("1234.5678").round(i32::MIN)), "0");
        assert_eq!(shown(decimal("1234.5678").round(i32::MAX)), "1234.5678");
        assert_eq!(decimal("-1.5").truncate().unwrap(), Int::from(-1));
        assert_eq!(decimal("1.9").truncate().unwrap(), Int::ONE);
    }

    #[test]
    fn a_big_integer_takes_the_bytes_of_its_magnitude() {
        let size = |bits: usize| Int::pow2(bits).unwrap().byte_size();
        let sizes = [10, 62, 63, 64, 127, 128, 191, 192, 200].map(size);
        assert_eq!(sizes, [8, 8, 8, 9, 16, 17, 24, 25, 26]);
        assert_eq!(Int::pow2(64).unwrap().neg().byte_size(), 9);
        assert_eq!(Int::pow2(64).unwrap().sub(&Int::ONE).unwrap().byte_size(), 8);
    }

    #[test]
    fn a_float_between_two_shortest_forms_takes_the_even_one() {
        // A quarter and three quarters at a size where one decimal place is all a float keeps.
        assert_eq!(float_digits(3_999_999_999_999_985.0 / 4.0), ("9999999999999962".into(), 14));
        assert_eq!(float_digits(3_999_999_999_999_987.0 / 4.0), ("9999999999999968".into(), 14));
        assert_eq!(float_digits(0.125), ("125".into(), -1));
        assert_eq!(float_digits(-2.5), ("25".into(), 0));
        assert_eq!(float_digits(5e-324), ("5".into(), -324));
        // The decimal a float computes as is the one it prints as.
        let tie = Number::from_f64(3_999_999_999_999_985.0 / 4.0);
        assert_eq!(shown(tie.mul(&whole(10))), "9.999999999999962e+15");
    }

    #[test]
    fn only_digits_around_one_point_are_a_decimal() {
        for text in ["1.5", "-1.5", "0.0", "-0.0", "007.50"] {
            assert!(Decimal::is_decimal(text.as_bytes()), "{text}");
        }
        for text in ["", "1", "1.", ".5", "+1.5", "1.5.2", "1e3", "1_0.5", " 1.5", "--1.5", "-.5"] {
            assert!(!Decimal::is_decimal(text.as_bytes()), "{text}");
            assert!(Decimal::parse(text).is_none(), "{text}");
        }
    }

    #[test]
    fn shifts_and_bits_follow_ruby() {
        let n = |value: i64| Int::from(value);
        assert_eq!(Int::pow2(70).unwrap().to_string(), "1180591620717411303424");
        assert_eq!(n(5).shift_right(1).unwrap(), n(2));
        assert_eq!(n(-5).shift_right(1).unwrap(), n(-3));
        assert_eq!(n(-5).shift_right(usize::MAX).unwrap(), n(-1));
        assert_eq!(n(5).shift_right(usize::MAX).unwrap(), n(0));
        assert_eq!(n(-5).shift_left(2).unwrap(), n(-20));
        assert_eq!(n(-3).low_bits(4).unwrap(), n(13));
        assert_eq!(n(5).low_bits(usize::MAX).unwrap(), n(5));
        assert_eq!(n(-5).low_bits(101).unwrap().to_string(), "2535301200456458802993406410747");
        assert_eq!(n(-5).low_bits(usize::MAX), Err(MathError::TooLarge));
    }

    #[test]
    fn integer_and_float_compare_exactly() {
        let big = int("9007199254740993");
        assert_eq!(compare_int_float(&big, 9007199254740992.0), Some(Ordering::Greater));
        assert_eq!(compare_int_float(&Int::ONE, 1.5), Some(Ordering::Less));
        assert_eq!(compare_int_float(&Int::ONE, 1.0), Some(Ordering::Equal));
        assert_eq!(compare_int_float(&Int::ONE, f64::NAN), None);
    }
}
