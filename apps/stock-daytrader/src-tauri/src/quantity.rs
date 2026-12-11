//! 주 단위로 입출력하고 내부에서는 1억분의 1주 정수로 계산한다.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, ops, str::FromStr};

#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct Quantity(u128);

// 업비트 BTC 수량이 소수점 8자리다.
const SCALE: u128 = 100_000_000;

impl From<u64> for Quantity {
    fn from(shares: u64) -> Self {
        Self(u128::from(shares) * SCALE)
    }
}

impl Quantity {
    pub fn shares(self) -> f64 {
        (self.0 / SCALE) as f64 + (self.0 % SCALE) as f64 / SCALE as f64
    }
    pub fn is_fractional(self) -> bool {
        !self.0.is_multiple_of(SCALE)
    }
    pub fn whole(self) -> Option<u64> {
        (!self.is_fractional())
            .then(|| u64::try_from(self.0 / SCALE).ok())
            .flatten()
    }
    pub fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl FromStr for Quantity {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
        let fraction = fraction.trim_end_matches('0');
        if whole.is_empty()
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || fraction.len() > 8
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("수량은 소수점 여덟 자리 이하의 음이 아닌 십진수여야 합니다");
        }
        let whole: u64 = whole.parse().map_err(|_| "수량 범위 초과")?;
        let fraction = fraction
            .bytes()
            .fold(0u128, |v, d| 10 * v + u128::from(d - b'0'))
            * 10u128.pow(8 - fraction.len() as u32);
        Ok(Self(u128::from(whole) * SCALE + fraction))
    }
}

impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0 / SCALE)?;
        if self.is_fractional() {
            let tail = format!("{:08}", self.0 % SCALE);
            write!(f, ".{}", tail.trim_end_matches('0'))?;
        }
        Ok(())
    }
}
impl fmt::Debug for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Serialize for Quantity {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.whole() {
            Some(q) => s.serialize_u64(q),
            None => s.serialize_str(&self.to_string()),
        }
    }
}
impl<'de> Deserialize<'de> for Quantity {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        match v {
            serde_json::Value::Number(n) => n
                .as_u64()
                .map(Self::from)
                .ok_or("소수 수량에는 십진 문자열이 필요합니다"),
            serde_json::Value::String(s) => s.parse(),
            _ => Err("수량 형식 오류"),
        }
        .map_err(serde::de::Error::custom)
    }
}
impl ops::Add for Quantity {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}
impl ops::Sub for Quantity {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}
impl ops::AddAssign for Quantity {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}
impl ops::SubAssign for Quantity {
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}
impl PartialEq<u64> for Quantity {
    fn eq(&self, rhs: &u64) -> bool {
        *self == Self::from(*rhs)
    }
}
impl PartialOrd<u64> for Quantity {
    fn partial_cmp(&self, rhs: &u64) -> Option<std::cmp::Ordering> {
        self.partial_cmp(&Self::from(*rhs))
    }
}
