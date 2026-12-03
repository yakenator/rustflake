//! Bind variables. The request's `bindings` take the form the server reads:
//! `{"1": {"type": "FIXED", "value": "1"}, "name": {...}}`. Positional binds are `?` (or `:1`) in SQL, named binds `:name`.
//!
//! | [`Param`] | type | value text |
//! |---|---|---|
//! | Null | ANY | null |
//! | Bool | BOOLEAN | `"true"` / `"false"` |
//! | Int, Number | FIXED | decimal text |
//! | Float | REAL | shortest round-trip text (`inf`, `-inf`, `nan`) |
//! | Text | TEXT | as is |
//! | Binary | BINARY | lower-case hex |
//! | Date | DATE | epoch milliseconds at UTC midnight |
//! | Time | TIME | nanoseconds since midnight |
//! | TimestampNtz, TimestampLtz | TIMESTAMP_NTZ, TIMESTAMP_LTZ | epoch nanoseconds |
//! | TimestampTz | TIMESTAMP_TZ | `"<epoch nanoseconds> <offset minutes + 1440>"` |
//! | Variant, Object, Array | VARIANT, OBJECT, ARRAY | JSON text |
//!
//! 바인드 변수. 요청 `bindings` 의 모양과 값 글자는 위 표와 같다.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};
use serde_json::{json, Map, Value as Json};

use crate::value::Decimal;
use crate::{Error, Result};

/// One bind value.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    /// NULL.
    Null,
    /// BOOLEAN.
    Bool(bool),
    /// Integer (NUMBER).
    Int(i64),
    /// Exact decimal (NUMBER(p,s)).
    Number(Decimal),
    /// FLOAT.
    Float(f64),
    /// VARCHAR.
    Text(String),
    /// BINARY.
    Binary(Vec<u8>),
    /// DATE.
    Date(NaiveDate),
    /// TIME.
    Time(NaiveTime),
    /// TIMESTAMP_NTZ.
    TimestampNtz(NaiveDateTime),
    /// TIMESTAMP_LTZ.
    TimestampLtz(DateTime<Utc>),
    /// TIMESTAMP_TZ.
    TimestampTz(DateTime<FixedOffset>),
    /// VARIANT.
    Variant(Json),
    /// OBJECT.
    Object(Json),
    /// ARRAY.
    Array(Json),
}

const NANOS_PER_SEC: i128 = 1_000_000_000;

fn epoch_nanos(secs: i64, subsec_nanos: u32) -> i128 {
    i128::from(secs) * NANOS_PER_SEC + i128::from(subsec_nanos)
}

impl Param {
    /// `{"type": …, "value": …}`.
    pub(crate) fn to_wire(&self) -> Result<Json> {
        let (ty, value): (&str, Json) = match self {
            Param::Null => ("ANY", Json::Null),
            Param::Bool(b) => ("BOOLEAN", Json::String(b.to_string())),
            Param::Int(i) => ("FIXED", Json::String(i.to_string())),
            Param::Number(d) => ("FIXED", Json::String(d.to_string())),
            Param::Float(f) => {
                let text = if f.is_nan() {
                    "nan".to_string()
                } else if f.is_infinite() {
                    if *f > 0.0 { "inf" } else { "-inf" }.to_string()
                } else {
                    format!("{f:?}")
                };
                ("REAL", Json::String(text))
            }
            Param::Text(s) => ("TEXT", Json::String(s.clone())),
            Param::Binary(b) => {
                let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
                ("BINARY", Json::String(hex))
            }
            Param::Date(d) => {
                let ms = d
                    .and_hms_opt(0, 0, 0)
                    .map(|t| t.and_utc().timestamp_millis())
                    .ok_or_else(|| Error::Config(format!("date {d} cannot be bound")))?;
                ("DATE", Json::String(ms.to_string()))
            }
            Param::Time(t) => {
                let nanos = i64::from(t.num_seconds_from_midnight()) * 1_000_000_000
                    + i64::from(t.nanosecond() % 1_000_000_000);
                ("TIME", Json::String(nanos.to_string()))
            }
            Param::TimestampNtz(t) => {
                let u = t.and_utc();
                (
                    "TIMESTAMP_NTZ",
                    Json::String(
                        epoch_nanos(u.timestamp(), u.timestamp_subsec_nanos()).to_string(),
                    ),
                )
            }
            Param::TimestampLtz(t) => (
                "TIMESTAMP_LTZ",
                Json::String(epoch_nanos(t.timestamp(), t.timestamp_subsec_nanos()).to_string()),
            ),
            Param::TimestampTz(t) => {
                let ns = epoch_nanos(t.timestamp(), t.timestamp_subsec_nanos());
                let offset_min = t.offset().local_minus_utc() / 60;
                (
                    "TIMESTAMP_TZ",
                    Json::String(format!("{ns} {}", offset_min + 1440)),
                )
            }
            Param::Variant(v) => ("VARIANT", Json::String(v.to_string())),
            Param::Object(v) => ("OBJECT", Json::String(v.to_string())),
            Param::Array(v) => ("ARRAY", Json::String(v.to_string())),
        };
        Ok(json!({"type": ty, "value": value}))
    }
}

macro_rules! from_impl {
    ($t:ty, $v:ident => $e:expr) => {
        impl From<$t> for Param {
            fn from($v: $t) -> Self {
                $e
            }
        }
    };
}

from_impl!(bool, v => Param::Bool(v));
from_impl!(i8, v => Param::Int(i64::from(v)));
from_impl!(i16, v => Param::Int(i64::from(v)));
from_impl!(i32, v => Param::Int(i64::from(v)));
from_impl!(i64, v => Param::Int(v));
from_impl!(u8, v => Param::Int(i64::from(v)));
from_impl!(u16, v => Param::Int(i64::from(v)));
from_impl!(u32, v => Param::Int(i64::from(v)));
from_impl!(f32, v => Param::Float(f64::from(v)));
from_impl!(f64, v => Param::Float(v));
from_impl!(&str, v => Param::Text(v.to_string()));
from_impl!(String, v => Param::Text(v));
from_impl!(Vec<u8>, v => Param::Binary(v));
from_impl!(&[u8], v => Param::Binary(v.to_vec()));
from_impl!(Decimal, v => Param::Number(v));
from_impl!(NaiveDate, v => Param::Date(v));
from_impl!(NaiveTime, v => Param::Time(v));
from_impl!(NaiveDateTime, v => Param::TimestampNtz(v));
from_impl!(DateTime<Utc>, v => Param::TimestampLtz(v));
from_impl!(DateTime<FixedOffset>, v => Param::TimestampTz(v));
from_impl!(Json, v => Param::Variant(v));

impl<T: Into<Param>> From<Option<T>> for Param {
    fn from(v: Option<T>) -> Self {
        v.map_or(Param::Null, Into::into)
    }
}

/// The binds of one statement.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Params {
    /// No binds.
    #[default]
    None,
    /// Positional binds (the first value is the first `?`, or `:1`).
    Positional(Vec<Param>),
    /// Named binds (the name of `:name` in SQL, with or without the leading `:`).
    Named(Vec<(String, Param)>),
}

impl Params {
    /// Makes named binds.
    pub fn named<K: Into<String>, V: Into<Param>>(
        items: impl IntoIterator<Item = (K, V)>,
    ) -> Params {
        Params::Named(
            items
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    /// 요청 `bindings`(없으면 None).
    pub(crate) fn to_wire(&self) -> Result<Option<Json>> {
        let mut map = Map::new();
        match self {
            Params::None => return Ok(None),
            Params::Positional(v) if v.is_empty() => return Ok(None),
            Params::Positional(v) => {
                for (i, p) in v.iter().enumerate() {
                    map.insert((i + 1).to_string(), p.to_wire()?);
                }
            }
            Params::Named(v) if v.is_empty() => return Ok(None),
            Params::Named(v) => {
                for (k, p) in v {
                    let key = k.strip_prefix(':').unwrap_or(k).to_string();
                    if key.is_empty() || key.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(Error::Config(format!(
                            "bind name {k:?} must be a name (use Params::Positional for numbered binds)"
                        )));
                    }
                    if map.insert(key, p.to_wire()?).is_some() {
                        return Err(Error::Config(format!("bind name {k:?} is given twice")));
                    }
                }
            }
        }
        Ok(Some(Json::Object(map)))
    }
}

impl From<()> for Params {
    fn from(_: ()) -> Self {
        Params::None
    }
}

impl From<Vec<Param>> for Params {
    fn from(v: Vec<Param>) -> Self {
        Params::Positional(v)
    }
}

impl From<&[Param]> for Params {
    fn from(v: &[Param]) -> Self {
        Params::Positional(v.to_vec())
    }
}

impl<const N: usize> From<[Param; N]> for Params {
    fn from(v: [Param; N]) -> Self {
        Params::Positional(v.to_vec())
    }
}

/// Positional binds in short: `params![1, "kiwi", None::<i64>]`.
#[macro_export]
macro_rules! params {
    () => { $crate::Params::None };
    ($($v:expr),+ $(,)?) => { $crate::Params::Positional(vec![$($crate::Param::from($v)),+]) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn wire(p: impl Into<Param>) -> Json {
        p.into().to_wire().unwrap()
    }

    #[test]
    fn values_are_written_the_way_the_server_reads_them() {
        assert_eq!(wire(Param::Null), json!({"type": "ANY", "value": null}));
        assert_eq!(wire(true), json!({"type": "BOOLEAN", "value": "true"}));
        assert_eq!(wire(-42i64), json!({"type": "FIXED", "value": "-42"}));
        assert_eq!(
            wire(Decimal::new(-1525, 2)),
            json!({"type": "FIXED", "value": "-15.25"})
        );
        assert_eq!(wire(1.5f64), json!({"type": "REAL", "value": "1.5"}));
        assert_eq!(wire(1e-7f64), json!({"type": "REAL", "value": "1e-7"}));
        assert_eq!(
            wire(f64::NEG_INFINITY),
            json!({"type": "REAL", "value": "-inf"})
        );
        assert_eq!(wire(f64::NAN), json!({"type": "REAL", "value": "nan"}));
        assert_eq!(wire("kiwi"), json!({"type": "TEXT", "value": "kiwi"}));
        assert_eq!(
            wire(vec![0xABu8, 0x01]),
            json!({"type": "BINARY", "value": "ab01"})
        );
        let d = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        assert_eq!(wire(d), json!({"type": "DATE", "value": "1796169600000"}));
        let t = NaiveTime::from_hms_nano_opt(1, 2, 3, 4).unwrap();
        assert_eq!(wire(t), json!({"type": "TIME", "value": "3723000000004"}));
        let ntz = d.and_hms_nano_opt(0, 0, 1, 5).unwrap();
        assert_eq!(
            wire(ntz),
            json!({"type": "TIMESTAMP_NTZ", "value": "1796169601000000005"})
        );
        let before_1970 = NaiveDate::from_ymd_opt(1969, 12, 31)
            .unwrap()
            .and_hms_nano_opt(23, 59, 59, 500_000_000)
            .unwrap();
        assert_eq!(
            wire(before_1970),
            json!({"type": "TIMESTAMP_NTZ", "value": "-500000000"})
        );
        let ltz = Utc.timestamp_opt(1, 0).unwrap();
        assert_eq!(
            wire(ltz),
            json!({"type": "TIMESTAMP_LTZ", "value": "1000000000"})
        );
        let tz = FixedOffset::east_opt(9 * 3600)
            .unwrap()
            .timestamp_opt(0, 0)
            .unwrap();
        assert_eq!(wire(tz), json!({"type": "TIMESTAMP_TZ", "value": "0 1980"}));
        assert_eq!(
            wire(Param::Object(json!({"a": 1}))),
            json!({"type": "OBJECT", "value": "{\"a\":1}"})
        );
        assert_eq!(wire(None::<i64>), json!({"type": "ANY", "value": null}));
    }

    #[test]
    fn positional_and_named_bindings() {
        let p = params![1, "x"];
        assert_eq!(
            p.to_wire().unwrap().unwrap(),
            json!({"1": {"type": "FIXED", "value": "1"}, "2": {"type": "TEXT", "value": "x"}})
        );
        let n = Params::named([(":id", Param::from(7)), ("name", Param::from("y"))]);
        assert_eq!(
            n.to_wire().unwrap().unwrap(),
            json!({"id": {"type": "FIXED", "value": "7"}, "name": {"type": "TEXT", "value": "y"}})
        );
        assert_eq!(Params::None.to_wire().unwrap(), None);
        assert_eq!(params![].to_wire().unwrap(), None);
        assert!(Params::named([("1", 1)]).to_wire().is_err());
        assert!(
            Params::named([("a", 1), (":A", 2)]).to_wire().is_ok(),
            "case is the server's business"
        );
        assert!(Params::named([("a", 1), (":a", 2)]).to_wire().is_err());
    }
}
