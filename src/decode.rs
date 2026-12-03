//! 결과 칸 읽기: JSON 셀 글자와 Arrow 열 → [`Value`].
//!
//! 서버는 같은 결과를 JSON 으로 보내든 Arrow 로 보내든 같은 값이 되게 만든다. 이
//! 모듈은 그 두 꼴을 거꾸로 읽는다. 형은 rowtype 의 `type`·`scale` 로 정하고, Arrow 는 물리 형으로 값을 꺼낸다.

use arrow::array::{Array, AsArray};
use arrow::datatypes::{
    DataType, Date32Type, Decimal128Type, Float32Type, Float64Type, Int16Type, Int32Type,
    Int64Type, Int8Type,
};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, Utc};

use crate::rowtype::RowType;

use crate::value::{Decimal, Value};
use crate::{Error, Result};

const NANOS: i128 = 1_000_000_000;

/// 열의 논리 형(rowtype `type` 의 소문자 이름).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Fixed,
    Real,
    Text,
    Boolean,
    Date,
    Time,
    Ntz,
    Ltz,
    Tz,
    Binary,
    Semi,
    Other,
}

impl Kind {
    pub(crate) fn of(rt: &RowType) -> Kind {
        match rt.type_name.to_ascii_lowercase().as_str() {
            "fixed" => Kind::Fixed,
            "real" => Kind::Real,
            "text" => Kind::Text,
            "boolean" => Kind::Boolean,
            "date" => Kind::Date,
            "time" => Kind::Time,
            "timestamp_ntz" => Kind::Ntz,
            "timestamp_ltz" => Kind::Ltz,
            "timestamp_tz" => Kind::Tz,
            "binary" => Kind::Binary,
            "variant" | "object" | "array" | "map" => Kind::Semi,
            _ => Kind::Other,
        }
    }
}

fn bad(col: &RowType, text: &str) -> Error {
    let shown: String = text.chars().take(40).collect();
    Error::protocol(format!(
        "column {} ({}) has an unreadable value {shown:?}",
        col.name, col.type_name
    ))
}

/// `"[-]secs[.frac]"` → 나노초(분수는 9자리까지).
fn scaled_seconds_to_nanos(text: &str) -> Option<i128> {
    let t = text.trim();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t),
    };
    let (int_part, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if int_part.is_empty() || frac.len() > 9 {
        return None;
    }
    if !int_part.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secs: i128 = int_part.parse().ok()?;
    let frac_ns: i128 = if frac.is_empty() {
        0
    } else {
        format!("{frac:0<9}").parse().ok()?
    };
    let v = secs.checked_mul(NANOS)?.checked_add(frac_ns)?;
    Some(if neg { -v } else { v })
}

fn nanos_to_utc(nanos: i128) -> Option<DateTime<Utc>> {
    let secs = i64::try_from(nanos.div_euclid(NANOS)).ok()?;
    let sub = u32::try_from(nanos.rem_euclid(NANOS)).ok()?;
    DateTime::from_timestamp(secs, sub)
}

fn nanos_to_time(nanos: i128) -> Option<NaiveTime> {
    let secs = u32::try_from(nanos.div_euclid(NANOS)).ok()?;
    let sub = u32::try_from(nanos.rem_euclid(NANOS)).ok()?;
    NaiveTime::from_num_seconds_from_midnight_opt(secs, sub)
}

fn days_to_date(days: i64) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(1970, 1, 1)?.checked_add_signed(chrono::Duration::try_days(days)?)
}

fn tz_value(nanos: i128, suffix: i64) -> Option<DateTime<FixedOffset>> {
    let offset_min = suffix - 1440;
    let offset = FixedOffset::east_opt(i32::try_from(offset_min * 60).ok()?)?;
    Some(nanos_to_utc(nanos)?.with_timezone(&offset))
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let t = text.trim();
    if !t.len().is_multiple_of(2) {
        return None;
    }
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(t.get(i..i + 2)?, 16).ok())
        .collect()
}

/// 반정형 글 → JSON 값(읽을 수 없으면 글 그대로).
fn semi_value(text: &str) -> Value {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => Value::Variant(v),
        Err(_) => Value::Variant(serde_json::Value::String(text.to_string())),
    }
}

/// JSON 셀 하나(문자열 또는 null) → 값.
pub(crate) fn json_cell(col: &RowType, kind: Kind, cell: Option<&str>) -> Result<Value> {
    let Some(text) = cell else {
        return Ok(Value::Null);
    };
    let v = match kind {
        Kind::Fixed => Value::Number(Decimal::parse(text).ok_or_else(|| bad(col, text))?),
        Kind::Real => Value::Float(match text {
            "NaN" => f64::NAN,
            "Infinity" | "inf" => f64::INFINITY,
            "-Infinity" | "-inf" => f64::NEG_INFINITY,
            t => t.parse().map_err(|_| bad(col, text))?,
        }),
        Kind::Text | Kind::Other => Value::Text(text.to_string()),
        Kind::Boolean => Value::Boolean(match text.trim() {
            "1" => true,
            "0" => false,
            t if t.eq_ignore_ascii_case("true") => true,
            t if t.eq_ignore_ascii_case("false") => false,
            _ => return Err(bad(col, text)),
        }),
        Kind::Date => Value::Date(
            text.trim()
                .parse::<i64>()
                .ok()
                .and_then(days_to_date)
                .ok_or_else(|| bad(col, text))?,
        ),
        Kind::Time => Value::Time(
            scaled_seconds_to_nanos(text)
                .and_then(nanos_to_time)
                .ok_or_else(|| bad(col, text))?,
        ),
        Kind::Ntz => Value::TimestampNtz(
            scaled_seconds_to_nanos(text)
                .and_then(nanos_to_utc)
                .ok_or_else(|| bad(col, text))?
                .naive_utc(),
        ),
        Kind::Ltz => Value::TimestampLtz(
            scaled_seconds_to_nanos(text)
                .and_then(nanos_to_utc)
                .ok_or_else(|| bad(col, text))?,
        ),
        Kind::Tz => {
            let (ts, suffix) = text.trim().split_once(' ').ok_or_else(|| bad(col, text))?;
            let nanos = scaled_seconds_to_nanos(ts).ok_or_else(|| bad(col, text))?;
            let suffix: i64 = suffix.trim().parse().map_err(|_| bad(col, text))?;
            Value::TimestampTz(tz_value(nanos, suffix).ok_or_else(|| bad(col, text))?)
        }
        Kind::Binary => Value::Binary(hex_decode(text).ok_or_else(|| bad(col, text))?),
        Kind::Semi => semi_value(text),
    };
    Ok(v)
}

fn int_at(array: &dyn Array, row: usize) -> Option<i128> {
    Some(match array.data_type() {
        DataType::Int8 => i128::from(array.as_primitive::<Int8Type>().value(row)),
        DataType::Int16 => i128::from(array.as_primitive::<Int16Type>().value(row)),
        DataType::Int32 => i128::from(array.as_primitive::<Int32Type>().value(row)),
        DataType::Int64 => i128::from(array.as_primitive::<Int64Type>().value(row)),
        DataType::Decimal128(_, _) => array.as_primitive::<Decimal128Type>().value(row),
        _ => return None,
    })
}

fn pow10(n: u32) -> i128 {
    10i128.pow(n.min(38))
}

/// `10^-scale` 초 단위 값 → 나노초.
fn units_to_nanos(v: i128, scale: u32) -> Option<i128> {
    let scale = scale.min(9);
    v.checked_mul(pow10(9 - scale))
}

fn struct_child<'a>(
    s: &'a arrow::array::StructArray,
    name: &str,
    index: usize,
) -> Option<&'a dyn Array> {
    s.column_by_name(name)
        .map(|a| a.as_ref())
        .or_else(|| (index < s.num_columns()).then(|| s.column(index).as_ref()))
}

fn text_at(array: &dyn Array, row: usize) -> Option<String> {
    match array.data_type() {
        DataType::Utf8 => Some(array.as_string::<i32>().value(row).to_string()),
        DataType::LargeUtf8 => Some(array.as_string::<i64>().value(row).to_string()),
        DataType::Utf8View => Some(array.as_string_view().value(row).to_string()),
        _ => None,
    }
}

/// Arrow 열의 한 칸 → 값.
pub(crate) fn arrow_cell(
    col: &RowType,
    kind: Kind,
    array: &dyn Array,
    row: usize,
) -> Result<Value> {
    if array.is_null(row) {
        return Ok(Value::Null);
    }
    let unread = || {
        Error::protocol(format!(
            "column {} ({}) has an unexpected Arrow type {}",
            col.name,
            col.type_name,
            array.data_type()
        ))
    };
    let scale = col.scale.unwrap_or(0);
    let v = match kind {
        Kind::Fixed => {
            let raw = int_at(array, row).ok_or_else(unread)?;
            let s = match array.data_type() {
                DataType::Decimal128(_, s) => u8::try_from(*s).unwrap_or(0),
                _ => u8::try_from(scale).unwrap_or(0),
            };
            Value::Number(Decimal::new(raw, s))
        }
        Kind::Real => match array.data_type() {
            DataType::Float64 => Value::Float(array.as_primitive::<Float64Type>().value(row)),
            DataType::Float32 => {
                Value::Float(f64::from(array.as_primitive::<Float32Type>().value(row)))
            }
            _ => return Err(unread()),
        },
        Kind::Text | Kind::Other => Value::Text(text_at(array, row).ok_or_else(unread)?),
        Kind::Semi => semi_value(&text_at(array, row).ok_or_else(unread)?),
        Kind::Boolean => match array.data_type() {
            DataType::Boolean => Value::Boolean(array.as_boolean().value(row)),
            _ => return Err(unread()),
        },
        Kind::Date => match array.data_type() {
            DataType::Date32 => Value::Date(
                days_to_date(i64::from(array.as_primitive::<Date32Type>().value(row)))
                    .ok_or_else(unread)?,
            ),
            _ => return Err(unread()),
        },
        Kind::Time => {
            let raw = int_at(array, row).ok_or_else(unread)?;
            Value::Time(
                units_to_nanos(raw, scale)
                    .and_then(nanos_to_time)
                    .ok_or_else(unread)?,
            )
        }
        Kind::Ntz | Kind::Ltz => {
            let nanos = match array.data_type() {
                DataType::Struct(_) => {
                    // {epoch: 초(내림), fraction: 나노초}
                    let s = array.as_struct();
                    let epoch = struct_child(s, "epoch", 0)
                        .and_then(|a| int_at(a, row))
                        .ok_or_else(unread)?;
                    let frac = struct_child(s, "fraction", 1)
                        .and_then(|a| int_at(a, row))
                        .ok_or_else(unread)?;
                    epoch.checked_mul(NANOS).and_then(|e| e.checked_add(frac))
                }
                _ => int_at(array, row).and_then(|v| units_to_nanos(v, scale)),
            }
            .ok_or_else(unread)?;
            let utc = nanos_to_utc(nanos).ok_or_else(unread)?;
            if kind == Kind::Ntz {
                Value::TimestampNtz(utc.naive_utc())
            } else {
                Value::TimestampLtz(utc)
            }
        }
        Kind::Tz => {
            let s = match array.data_type() {
                DataType::Struct(_) => array.as_struct(),
                _ => return Err(unread()),
            };
            let (nanos, suffix) = if s.num_columns() >= 3 {
                // {epoch: 초, fraction: 나노초, timezone}
                let epoch = struct_child(s, "epoch", 0)
                    .and_then(|a| int_at(a, row))
                    .ok_or_else(unread)?;
                let frac = struct_child(s, "fraction", 1)
                    .and_then(|a| int_at(a, row))
                    .ok_or_else(unread)?;
                let tz = struct_child(s, "timezone", 2)
                    .and_then(|a| int_at(a, row))
                    .ok_or_else(unread)?;
                (
                    epoch.checked_mul(NANOS).and_then(|e| e.checked_add(frac)),
                    tz,
                )
            } else {
                // {epoch: 10^-s 초, timezone}
                let epoch = struct_child(s, "epoch", 0)
                    .and_then(|a| int_at(a, row))
                    .ok_or_else(unread)?;
                let tz = struct_child(s, "timezone", 1)
                    .and_then(|a| int_at(a, row))
                    .ok_or_else(unread)?;
                (units_to_nanos(epoch, scale), tz)
            };
            let suffix = i64::try_from(suffix).map_err(|_| unread())?;
            Value::TimestampTz(nanos.and_then(|n| tz_value(n, suffix)).ok_or_else(unread)?)
        }
        Kind::Binary => match array.data_type() {
            DataType::Binary => Value::Binary(array.as_binary::<i32>().value(row).to_vec()),
            DataType::LargeBinary => Value::Binary(array.as_binary::<i64>().value(row).to_vec()),
            _ => return Err(unread()),
        },
    };
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDateTime, TimeZone};

    fn rt(type_name: &str, scale: Option<u32>) -> RowType {
        serde_json::from_value(serde_json::json!({
            "name": "C", "type": type_name, "precision": null, "scale": scale, "length": null,
            "byteLength": null, "nullable": true, "fixed": false, "database": "", "schema": "",
            "table": "", "collation": null
        }))
        .unwrap()
    }

    fn cell(type_name: &str, scale: Option<u32>, text: &str) -> Value {
        let r = rt(type_name, scale);
        json_cell(&r, Kind::of(&r), Some(text)).unwrap()
    }

    #[test]
    fn json_cells_written_by_the_server_read_back() {
        // YakLake 서버의 JSON 셀 인코더가 실제로 쓴 글(고정 값)을 읽는다 — 같은 값으로 돌아와야 한다.
        assert_eq!(
            cell("fixed", Some(2), "-15.25"),
            Value::Number(Decimal::new(-1525, 2))
        );
        assert_eq!(cell("real", None, "1.5e-7"), Value::Float(1.5e-7));
        assert!(matches!(cell("real", None, "NaN"), Value::Float(f) if f.is_nan()));
        assert_eq!(
            cell("real", None, "-Infinity"),
            Value::Float(f64::NEG_INFINITY)
        );
        assert_eq!(cell("boolean", None, "1"), Value::Boolean(true));
        assert_eq!(
            cell("date", None, "-1"),
            Value::Date(NaiveDate::from_ymd_opt(1969, 12, 31).unwrap())
        );
        assert_eq!(
            cell("time", Some(9), "3723.000000004"),
            Value::Time(NaiveTime::from_hms_nano_opt(1, 2, 3, 4).unwrap())
        );
        let ntz =
            NaiveDateTime::parse_from_str("1969-12-31 23:59:58.5", "%Y-%m-%d %H:%M:%S%.f").unwrap();
        assert_eq!(
            cell("timestamp_ntz", Some(9), "-1.500000000"),
            Value::TimestampNtz(ntz)
        );
        assert_eq!(
            cell("timestamp_ltz", Some(3), "1761955200.123"),
            Value::TimestampLtz(Utc.timestamp_opt(1_761_955_200, 123_000_000).unwrap())
        );
        let tz = "0 1980";
        let want = FixedOffset::east_opt(9 * 3600)
            .unwrap()
            .timestamp_opt(0, 0)
            .unwrap();
        let got = cell("timestamp_tz", Some(0), tz);
        assert_eq!(got, Value::TimestampTz(want));
        if let Value::TimestampTz(t) = got {
            assert_eq!(t.offset().local_minus_utc(), 9 * 3600);
        }
        assert_eq!(
            cell("binary", None, "AB01"),
            Value::Binary(vec![0xAB, 0x01])
        );
        assert_eq!(
            cell("variant", None, "{\n  \"a\": [1, 2]\n}"),
            Value::Variant(serde_json::json!({"a": [1, 2]}))
        );
        assert_eq!(
            cell("array", None, "[]"),
            Value::Variant(serde_json::json!([]))
        );
        assert_eq!(cell("text", None, "kiwi"), Value::Text("kiwi".into()));
        let r = rt("fixed", Some(0));
        assert_eq!(json_cell(&r, Kind::Fixed, None).unwrap(), Value::Null);
        assert!(json_cell(&r, Kind::Fixed, Some("x1")).is_err());
    }

    #[test]
    fn arrow_cells_of_every_physical_layout() {
        use arrow::array::{
            ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array, Float64Array,
            Int32Array, Int64Array, Int8Array, StringArray, StructArray,
        };
        use arrow::datatypes::{Field, Fields};
        use std::sync::Arc;
        let check = |ty: &str, scale: Option<u32>, a: ArrayRef, want: Value| {
            let r = rt(ty, scale);
            assert_eq!(
                arrow_cell(&r, Kind::of(&r), a.as_ref(), 0).unwrap(),
                want,
                "{ty}"
            );
        };
        check(
            "fixed",
            Some(2),
            Arc::new(Int8Array::from(vec![-125])),
            Value::Number(Decimal::new(-125, 2)),
        );
        check(
            "fixed",
            Some(0),
            Arc::new(
                Decimal128Array::from(vec![i128::MAX / 10])
                    .with_precision_and_scale(38, 0)
                    .unwrap(),
            ),
            Value::Number(Decimal::new(i128::MAX / 10, 0)),
        );
        check(
            "real",
            None,
            Arc::new(Float64Array::from(vec![2.5])),
            Value::Float(2.5),
        );
        check(
            "text",
            None,
            Arc::new(StringArray::from(vec!["ä"])),
            Value::Text("ä".into()),
        );
        check(
            "object",
            None,
            Arc::new(StringArray::from(vec!["{\"k\":1}"])),
            Value::Variant(serde_json::json!({"k": 1})),
        );
        check(
            "boolean",
            None,
            Arc::new(BooleanArray::from(vec![false])),
            Value::Boolean(false),
        );
        check(
            "date",
            None,
            Arc::new(Date32Array::from(vec![20423])),
            Value::Date(NaiveDate::from_ymd_opt(2025, 12, 1).unwrap()),
        );
        check(
            "time",
            Some(3),
            Arc::new(Int32Array::from(vec![3_723_004])),
            Value::Time(NaiveTime::from_hms_milli_opt(1, 2, 3, 4).unwrap()),
        );
        check(
            "timestamp_ltz",
            Some(6),
            Arc::new(Int64Array::from(vec![1_500_000])),
            Value::TimestampLtz(Utc.timestamp_opt(1, 500_000_000).unwrap()),
        );
        let ts_struct = |epoch: i64, frac: i32| -> ArrayRef {
            Arc::new(StructArray::new(
                Fields::from(vec![
                    Field::new("epoch", DataType::Int64, false),
                    Field::new("fraction", DataType::Int32, false),
                ]),
                vec![
                    Arc::new(Int64Array::from(vec![epoch])),
                    Arc::new(Int32Array::from(vec![frac])),
                ],
                None,
            ))
        };
        check(
            "timestamp_ntz",
            Some(9),
            ts_struct(-2, 500_000_000),
            Value::TimestampNtz(Utc.timestamp_opt(-2, 500_000_000).unwrap().naive_utc()),
        );
        let tz2: ArrayRef = Arc::new(StructArray::new(
            Fields::from(vec![
                Field::new("epoch", DataType::Int64, false),
                Field::new("timezone", DataType::Int32, false),
            ]),
            vec![
                Arc::new(Int64Array::from(vec![1_000])),
                Arc::new(Int32Array::from(vec![1440 - 90])),
            ],
            None,
        ));
        let want = FixedOffset::west_opt(90 * 60)
            .unwrap()
            .timestamp_opt(1, 0)
            .unwrap();
        check("timestamp_tz", Some(3), tz2, Value::TimestampTz(want));
        let tz3: ArrayRef = Arc::new(StructArray::new(
            Fields::from(vec![
                Field::new("epoch", DataType::Int64, false),
                Field::new("fraction", DataType::Int32, false),
                Field::new("timezone", DataType::Int32, false),
            ]),
            vec![
                Arc::new(Int64Array::from(vec![1])),
                Arc::new(Int32Array::from(vec![5])),
                Arc::new(Int32Array::from(vec![1440])),
            ],
            None,
        ));
        let want = FixedOffset::east_opt(0)
            .unwrap()
            .timestamp_opt(1, 5)
            .unwrap();
        check("timestamp_tz", Some(9), tz3, Value::TimestampTz(want));
        check(
            "binary",
            None,
            Arc::new(BinaryArray::from(vec![&b"\x00\xff"[..]])),
            Value::Binary(vec![0, 255]),
        );
        let nulls: ArrayRef = Arc::new(Int64Array::from(vec![None::<i64>]));
        check("fixed", Some(0), nulls, Value::Null);
        let r = rt("boolean", None);
        assert!(arrow_cell(&r, Kind::Boolean, &Int64Array::from(vec![1]), 0).is_err());
    }
}
