//! Result values and exact decimals.
//!
//! | Server type (rowtype `type`) | [`Value`] |
//! |---|---|
//! | `fixed` (NUMBER(p,s)) | [`Value::Number`] — exact decimal ([`Decimal`], i128 + scale) |
//! | `real` (FLOAT) | [`Value::Float`] |
//! | `text` (VARCHAR) | [`Value::Text`] |
//! | `boolean` | [`Value::Boolean`] |
//! | `date` | [`Value::Date`] |
//! | `time` | [`Value::Time`] |
//! | `timestamp_ntz` | [`Value::TimestampNtz`] (wall-clock time) |
//! | `timestamp_ltz` | [`Value::TimestampLtz`] (an instant in UTC — converting to the session time zone is up to you) |
//! | `timestamp_tz` | [`Value::TimestampTz`] (an instant with the value's own offset) |
//! | `binary` | [`Value::Binary`] |
//! | `variant`, `object`, `array`, `map` | [`Value::Variant`] (`serde_json::Value`) |
//! | `vector` (VECTOR(INT, n), VECTOR(FLOAT, n)) | [`Value::Variant`] — a JSON array of n numbers: integers for INT, floats for FLOAT (each the value of the shortest text of the 32-bit float, so `0.1` stays `0.1`) |
//! | `decfloat` (DECFLOAT) | [`Value::Text`] — exact decimal text such as `0.3`, `-12.5` or `1E+200` ([`Decimal`] cannot hold such exponents) |
//!
//! Some types arrive under one of the types above; [`Column`](crate::Column) tells them apart:
//!
//! | Type | Arrives as | Column |
//! |---|---|---|
//! | UUID | `text` → [`Value::Text`] (lower-case `8-4-4-4-12`) | `length` 36 |
//! | IPADDRESS | `text` → [`Value::Text`] | `length` 39 |
//! | GEOGRAPHY, GEOMETRY | GeoJSON: `object` → [`Value::Variant`] · WKT/EWKT: `text` → [`Value::Text`] · WKB/EWKB: `binary` → [`Value::Binary`] | `ext_type_name` `GEOGRAPHY` / `GEOMETRY` |
//!
//! A VECTOR value is checked against the column: the number of elements must equal `vector_dimension` and each element
//! must fit the element type, or the result is refused with [`Error::Protocol`](crate::Error::Protocol) — a vector is
//! never cut or padded.
//!
//! 결과 값과 10진수. 서버 형과 [`Value`] 의 짝은 위 표와 같다. VECTOR 는 JSON 배열(INT=정수, FLOAT=f32 의 가장 짧은 글 값),
//! DECFLOAT 는 정확한 10진 글이다. UUID·IPADDRESS·GEOGRAPHY·GEOMETRY 는 다른 형으로 오고, 열 정보([`Column`](crate::Column))로
//! 가른다.

use std::fmt;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};

/// An exact decimal: `unscaled × 10^-scale`. Holds up to NUMBER(38).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Decimal {
    /// The unscaled integer value.
    pub unscaled: i128,
    /// Digits after the decimal point (0..=38).
    pub scale: u8,
}

impl Decimal {
    /// Makes a decimal.
    pub fn new(unscaled: i128, scale: u8) -> Self {
        Decimal { unscaled, scale }
    }

    /// As i64, when the value is a whole number that fits.
    pub fn to_i64(&self) -> Option<i64> {
        let p = 10i128.checked_pow(u32::from(self.scale))?;
        if self.unscaled % p != 0 {
            return None;
        }
        i64::try_from(self.unscaled / p).ok()
    }

    /// As f64 (may lose precision).
    pub fn to_f64(&self) -> f64 {
        // 글자를 거쳐 가장 가까운 값을 얻는다.
        self.to_string().parse().unwrap_or(f64::NAN)
    }

    /// Parses decimal text such as `"-12.50"` (no exponent). The scale is the number of digits written.
    pub fn parse(text: &str) -> Option<Decimal> {
        let t = text.trim();
        let (neg, digits) = match t.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, t.strip_prefix('+').unwrap_or(t)),
        };
        let (int_part, frac_part) = digits.split_once('.').unwrap_or((digits, ""));
        if int_part.is_empty() && frac_part.is_empty() {
            return None;
        }
        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let scale = u8::try_from(frac_part.len()).ok().filter(|s| *s <= 38)?;
        let mut v: i128 = 0;
        for b in int_part.bytes().chain(frac_part.bytes()) {
            v = v.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
        }
        Some(Decimal::new(if neg { -v } else { v }, scale))
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.unscaled.unsigned_abs().to_string();
        let scale = usize::from(self.scale);
        if self.unscaled < 0 {
            f.write_str("-")?;
        }
        if scale == 0 {
            return f.write_str(&digits);
        }
        if digits.len() <= scale {
            write!(f, "0.{}{}", "0".repeat(scale - digits.len()), digits)
        } else {
            let (i, d) = digits.split_at(digits.len() - scale);
            write!(f, "{i}.{d}")
        }
    }
}

/// One result value.
///
/// The enum is `#[non_exhaustive]` so that later releases can add variants for new server types without breaking your
/// code: a `match` on it needs a `_ =>` arm.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// NULL.
    Null,
    /// BOOLEAN.
    Boolean(bool),
    /// NUMBER(p,s).
    Number(Decimal),
    /// FLOAT.
    Float(f64),
    /// VARCHAR, and types sent as text (DECFLOAT, UUID, IPADDRESS, GEOGRAPHY/GEOMETRY as WKT).
    Text(String),
    /// BINARY.
    Binary(Vec<u8>),
    /// DATE.
    Date(NaiveDate),
    /// TIME.
    Time(NaiveTime),
    /// TIMESTAMP_NTZ.
    TimestampNtz(NaiveDateTime),
    /// TIMESTAMP_LTZ (an instant in UTC).
    TimestampLtz(DateTime<Utc>),
    /// TIMESTAMP_TZ.
    TimestampTz(DateTime<FixedOffset>),
    /// VARIANT, OBJECT, ARRAY, MAP or VECTOR (a JSON array of numbers).
    Variant(serde_json::Value),
}

impl Value {
    /// Whether the value is NULL.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// As an integer (a whole NUMBER, a whole FLOAT, numeric text, or a BOOLEAN as 0/1).
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Number(d) => d.to_i64(),
            Value::Float(f) if f.fract() == 0.0 && f.is_finite() => Some(*f as i64),
            Value::Text(s) => s.trim().parse().ok(),
            Value::Boolean(b) => Some(i64::from(*b)),
            _ => None,
        }
    }

    /// As a float.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(d) => Some(d.to_f64()),
            Value::Float(f) => Some(*f),
            Value::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// The text of a TEXT value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    /// The value of a BOOLEAN.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    /// The JSON of a semi-structured value.
    pub fn as_json(&self) -> Option<&serde_json::Value> {
        match self {
            Value::Variant(v) => Some(v),
            _ => None,
        }
    }
}

impl fmt::Display for Value {
    /// Human-readable text (NULL prints as `NULL`).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("NULL"),
            Value::Boolean(b) => write!(f, "{}", if *b { "true" } else { "false" }),
            Value::Number(d) => write!(f, "{d}"),
            Value::Float(x) => write!(f, "{x}"),
            Value::Text(s) => f.write_str(s),
            Value::Binary(b) => {
                for byte in b {
                    write!(f, "{byte:02X}")?;
                }
                Ok(())
            }
            Value::Date(d) => write!(f, "{d}"),
            Value::Time(t) => write!(f, "{t}"),
            Value::TimestampNtz(t) => write!(f, "{t}"),
            Value::TimestampLtz(t) => write!(f, "{}", t.to_rfc3339()),
            Value::TimestampTz(t) => write!(f, "{}", t.to_rfc3339()),
            Value::Variant(v) => write!(f, "{v}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_round_trips_and_converts() {
        for text in [
            "0",
            "42",
            "-42",
            "15.25",
            "-0.50",
            "0.001",
            "12345678901234567890123456789012345678",
        ] {
            let d = Decimal::parse(text).unwrap();
            assert_eq!(d.to_string(), text, "{text}");
        }
        assert_eq!(Decimal::parse("15.00").unwrap().to_i64(), Some(15));
        assert_eq!(Decimal::parse("15.25").unwrap().to_i64(), None);
        assert_eq!(Decimal::parse("-3.5").unwrap().to_f64(), -3.5);
        assert!(Decimal::parse("1e5").is_none());
        assert!(Decimal::parse("").is_none());
        assert!(Decimal::parse("-").is_none());
        assert!(Decimal::parse("1.2.3").is_none());
        assert_eq!(Decimal::new(-5, 3).to_string(), "-0.005");
    }

    #[test]
    fn value_accessors() {
        assert_eq!(Value::Number(Decimal::new(7, 0)).as_i64(), Some(7));
        assert_eq!(Value::Float(2.0).as_i64(), Some(2));
        assert_eq!(Value::Text("9".into()).as_i64(), Some(9));
        assert_eq!(Value::Binary(vec![0xAB, 0x01]).to_string(), "AB01");
        assert!(Value::Null.is_null());
        assert_eq!(Value::Null.to_string(), "NULL");
    }
}
