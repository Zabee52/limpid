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

/// Why an operation has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathError {
    DividedByZero,
    TooLarge,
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

    /// Quotient and remainder, for a divisor that is not zero. Schoolbook: one quotient limb at a
    /// time, found by bisection, which is slow and cannot go wrong.
    pub(super) fn mag_divrem(a: &[u32], b: &[u32]) -> (Mag, Mag) {
        if mag_cmp(a, b) == Ordering::Less {
            return (vec![0], a.to_vec());
        }
        if let [d] = *b {
            let (q, r) = mag_divrem_small(a, d);
            return (q, vec![r]);
        }
        let mut quotient = vec![0u32; a.len()];
        let mut rem: Mag = vec![0];
        for (slot, &limb) in quotient.iter_mut().zip(a).rev() {
            rem.insert(0, limb);
            rem = trim(rem);
            let (mut lo, mut hi) = (0u32, (BASE - 1) as u32);
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                if mag_cmp(&mag_mul_small(b, mid), &rem) == Ordering::Greater {
                    hi = mid - 1;
                } else {
                    lo = mid;
                }
            }
            if lo > 0 {
                rem = mag_sub(&rem, &mag_mul_small(b, lo));
            }
            *slot = lo;
        }
        (trim(quotient), rem)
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
    Mag, mag_add, mag_cmp, mag_divrem, mag_from_u128, mag_is_zero, mag_mul, mag_pow10, mag_sub,
    mag_to_u128, trim,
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

    /// Ruby's `Integer#size`: the bytes of the machine representation.
    pub fn byte_size(&self) -> usize {
        match &self.0 {
            Repr::Small(_) => 8,
            Repr::Big(b) => {
                let bits = b.mag.len() as f64 * (BASE as f64).log2();
                ((bits / 64.0).ceil() as usize).max(2).saturating_mul(8)
            }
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

/// An exact decimal: `mantissa / 10^scale`.
#[derive(Clone, Debug)]
pub struct Decimal {
    mantissa: Int,
    scale: u32,
}

impl Decimal {
    /// Reads `-?digits.digits`, the only text Liquid treats as a decimal.
    pub fn parse(text: &str) -> Option<Decimal> {
        let (whole, fraction) = text.split_once('.')?;
        let digits = whole.strip_prefix('-').unwrap_or(whole);
        let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !all_digits(digits) || !all_digits(fraction) {
            return None;
        }
        let mantissa = Int::parse(&format!("{whole}{fraction}"))?;
        let mantissa = if whole.starts_with('-') && !mantissa.is_negative() {
            mantissa.neg()
        } else {
            mantissa
        };
        Some(Decimal { mantissa, scale: u32::try_from(fraction.len()).ok()? })
    }

    /// The decimal a float prints as, which is how Ruby's `BigDecimal(float.to_s)` reads it.
    /// `None` for NaN and the infinities.
    pub fn from_f64(f: f64) -> Option<Decimal> {
        if !f.is_finite() {
            return None;
        }
        let text = format!("{f:e}");
        let (mantissa, exponent) = text.split_once('e')?;
        let exponent: i32 = exponent.parse().ok()?;
        let fraction_digits = mantissa.split_once('.').map_or(0, |(_, frac)| frac.len()) as i32;
        let mantissa = Int::parse(&mantissa.replace('.', ""))?;
        let scale = fraction_digits.saturating_sub(exponent);
        if scale >= 0 {
            Some(Decimal { mantissa, scale: scale as u32 })
        } else {
            let shifted = mantissa.mul(&Int::pow10(scale.unsigned_abs()).ok()?).ok()?;
            Some(Decimal { mantissa: shifted, scale: 0 })
        }
    }

    pub fn from_int(n: &Int) -> Decimal {
        Decimal { mantissa: n.clone(), scale: 0 }
    }

    pub fn to_f64(&self) -> f64 {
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

    pub fn add(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        let (a, b, scale) = self.aligned(rhs)?;
        Ok(Decimal { mantissa: a.add(&b)?, scale })
    }

    pub fn sub(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        let (a, b, scale) = self.aligned(rhs)?;
        Ok(Decimal { mantissa: a.sub(&b)?, scale })
    }

    pub fn mul(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        let scale = self.scale.checked_add(rhs.scale).ok_or(MathError::TooLarge)?;
        Ok(Decimal { mantissa: self.mantissa.mul(&rhs.mantissa)?, scale })
    }

    pub fn div(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        if rhs.is_zero() {
            return Err(MathError::DividedByZero);
        }
        let (a, b, _) = self.aligned(rhs)?;
        let extra = DIVISION_DIGITS.saturating_add(b.digits().saturating_sub(a.digits()));
        let numerator = a.mul(&Int::pow10(extra)?)?;
        // Truncated toward zero, like the reference's quotient.
        let negative = numerator.is_negative() != b.is_negative();
        let (q, _) = numerator.abs().div_mod_floor(&b.abs())?;
        Ok(Decimal { mantissa: if negative { q.neg() } else { q }, scale: extra })
    }

    /// The remainder with the sign of the divisor, as Ruby's `%` gives it.
    pub fn modulo(&self, rhs: &Decimal) -> Result<Decimal, MathError> {
        if rhs.is_zero() {
            return Err(MathError::DividedByZero);
        }
        let (a, b, scale) = self.aligned(rhs)?;
        let (_, remainder) = a.div_mod_floor(&b)?;
        Ok(Decimal { mantissa: remainder, scale })
    }

    pub fn compare(&self, rhs: &Decimal) -> Ordering {
        match self.aligned(rhs) {
            Ok((a, b, _)) => a.cmp(&b),
            // Only a number too long to align gets here, and its sign and length decide.
            Err(_) => self.to_f64().total_cmp(&rhs.to_f64()),
        }
    }

    pub fn neg(&self) -> Decimal {
        Decimal { mantissa: self.mantissa.neg(), scale: self.scale }
    }

    pub fn is_negative(&self) -> bool {
        self.mantissa.is_negative()
    }

    pub fn floor(&self) -> Result<Int, MathError> {
        Ok(self.mantissa.div_mod_floor(&Int::pow10(self.scale)?)?.0)
    }

    pub fn ceil(&self) -> Result<Int, MathError> {
        Ok(self.neg().floor()?.neg())
    }

    /// Rounds half away from zero to `places` decimal places. Negative places round to tens,
    /// hundreds and so on.
    pub fn round(&self, places: i64) -> Result<Decimal, MathError> {
        if places >= self.scale as i64 {
            return Ok(self.clone());
        }
        let drop = (self.scale as i64).saturating_sub(places);
        let drop = u32::try_from(drop).map_err(|_| MathError::TooLarge)?;
        let unit = Int::pow10(drop)?;
        let half = unit.div_mod_floor(&Int::from(2i64))?.0;
        let magnitude = self.mantissa.abs().add(&half)?.div_mod_floor(&unit)?.0;
        let rounded = if self.is_negative() { magnitude.neg() } else { magnitude };
        if places >= 0 {
            Ok(Decimal { mantissa: rounded, scale: places as u32 })
        } else {
            Ok(Decimal {
                mantissa: rounded.mul(&Int::pow10(places.unsigned_abs() as u32)?)?,
                scale: 0,
            })
        }
    }
}

/// What a math filter computes with.
#[derive(Clone, Debug)]
pub enum Number {
    Int(Int),
    Decimal(Decimal),
    /// NaN or an infinity, which no decimal can hold. Arithmetic with one is float arithmetic.
    NonFinite(f64),
}

impl Number {
    pub fn from_f64(f: f64) -> Number {
        Decimal::from_f64(f).map_or(Number::NonFinite(f), Number::Decimal)
    }

    pub fn to_f64(&self) -> f64 {
        match self {
            Number::Int(n) => n.to_f64(),
            Number::Decimal(d) => d.to_f64(),
            Number::NonFinite(f) => *f,
        }
    }

    pub fn is_int(&self) -> bool {
        matches!(self, Number::Int(_))
    }

    fn decimal(&self) -> Option<Decimal> {
        match self {
            Number::Int(n) => Some(Decimal::from_int(n)),
            Number::Decimal(d) => Some(d.clone()),
            Number::NonFinite(_) => None,
        }
    }

    fn combine(
        &self,
        rhs: &Number,
        ints: impl Fn(&Int, &Int) -> Result<Int, MathError>,
        decimals: impl Fn(&Decimal, &Decimal) -> Result<Decimal, MathError>,
        floats: impl Fn(f64, f64) -> f64,
    ) -> Result<Number, MathError> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return ints(a, b).map(Number::Int);
        }
        match (self.decimal(), rhs.decimal()) {
            (Some(a), Some(b)) => decimals(&a, &b).map(Number::Decimal),
            _ => Ok(Number::NonFinite(floats(self.to_f64(), rhs.to_f64()))),
        }
    }

    pub fn add(&self, rhs: &Number) -> Result<Number, MathError> {
        self.combine(rhs, Int::add, Decimal::add, |a, b| a + b)
    }

    pub fn sub(&self, rhs: &Number) -> Result<Number, MathError> {
        self.combine(rhs, Int::sub, Decimal::sub, |a, b| a - b)
    }

    pub fn mul(&self, rhs: &Number) -> Result<Number, MathError> {
        self.combine(rhs, Int::mul, Decimal::mul, |a, b| a * b)
    }

    /// Only an integer divided by the integer zero fails. A decimal divided by zero is an
    /// infinity, or NaN when it is zero itself, as Ruby's BigDecimal gives.
    pub fn div(&self, rhs: &Number) -> Result<Number, MathError> {
        let both_ints = self.is_int() && rhs.is_int();
        if !both_ints && rhs.decimal().is_some_and(|divisor| divisor.is_zero()) {
            return Ok(Number::NonFinite(self.to_f64() / 0.0));
        }
        self.combine(rhs, |a, b| a.div_mod_floor(b).map(|(q, _)| q), Decimal::div, |a, b| a / b)
    }

    pub fn modulo(&self, rhs: &Number) -> Result<Number, MathError> {
        self.combine(
            rhs,
            |a, b| a.div_mod_floor(b).map(|(_, r)| r),
            Decimal::modulo,
            |a, b| a - b * (a / b).floor(),
        )
    }

    pub fn abs(&self) -> Number {
        match self {
            Number::Int(n) => Number::Int(n.abs()),
            Number::Decimal(d) => {
                Number::Decimal(if d.is_negative() { d.neg() } else { d.clone() })
            }
            Number::NonFinite(f) => Number::NonFinite(f.abs()),
        }
    }

    /// `None` when one side is NaN.
    pub fn compare(&self, rhs: &Number) -> Option<Ordering> {
        if let (Number::Int(a), Number::Int(b)) = (self, rhs) {
            return Some(a.cmp(b));
        }
        match (self.decimal(), rhs.decimal()) {
            (Some(a), Some(b)) => Some(a.compare(&b)),
            _ => self.to_f64().partial_cmp(&rhs.to_f64()),
        }
    }

    /// `None` for NaN and the infinities, which have no floor.
    pub fn floor(&self) -> Option<Result<Int, MathError>> {
        match self {
            Number::Int(n) => Some(Ok(n.clone())),
            Number::Decimal(d) => Some(d.floor()),
            Number::NonFinite(_) => None,
        }
    }

    pub fn ceil(&self) -> Option<Result<Int, MathError>> {
        match self {
            Number::Int(n) => Some(Ok(n.clone())),
            Number::Decimal(d) => Some(d.ceil()),
            Number::NonFinite(_) => None,
        }
    }

    pub fn round(&self, places: i64) -> Result<Number, MathError> {
        match self {
            Number::Int(n) if places >= 0 => Ok(Number::Int(n.clone())),
            Number::Int(n) => Decimal::from_int(n).round(places)?.floor().map(Number::Int),
            Number::Decimal(d) => d.round(places).map(Number::Decimal),
            Number::NonFinite(f) => Ok(Number::NonFinite(*f)),
        }
    }
}

impl From<Number> for super::Value {
    /// What a math filter gives back: an integer as it is, and a decimal as a float again.
    fn from(number: Number) -> super::Value {
        match number {
            Number::Int(n) => super::Value::Int(n),
            other => super::Value::Float(other.to_f64()),
        }
    }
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
