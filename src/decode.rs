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
    /// VECTOR: 값은 원소 형(rowtype `fields[0].type`)대로 고른 JSON 배열(`Value::Variant`).
    Vector,
    /// DECFLOAT: 값은 10진 글(`Value::Text`) — `Decimal`(i128 + 소수 자릿수 38 이하)은 `1E+200` 같은 지수를 담지 못한다.
    Decfloat,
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
            "vector" => Kind::Vector,
            "decfloat" => Kind::Decfloat,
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

/// DECFLOAT 의 유효 숫자 최대 자릿수.
const DECFLOAT_DIGITS: u32 = 38;
/// 과학 표기 지수(첫 자리의 자리값)의 범위 — Arrow 의 Int16 지수가 38자리 계수로도 담을 수 있는 범위.
const DECFLOAT_MAX_ADJUSTED: i64 = 32_767;
const DECFLOAT_MIN_ADJUSTED: i64 = -32_768 + (DECFLOAT_DIGITS as i64 - 1);

fn digits_u128(mut v: u128) -> u32 {
    let mut n = 0;
    while v > 0 {
        v /= 10;
        n += 1;
    }
    n
}

/// DECFLOAT 값 `(-1)^negative × coef × 10^exp` → 서버가 JSON 셀에 쓰는 것과 같은 10진 글. 범위를 넘으면 None.
///
/// 규칙: 계수가 38자리를 넘으면 0 에서 먼 쪽으로 반올림해 38자리로, 끝자리 0 은 뗀다(한 값에 한 글 — `1.50` 은 `1.5`).
/// 보통 표기의 숫자 자리가 38 이하이면 보통 표기(`123.45`, `0.001`, `1000`), 아니면 지수 표기(`1.5E+40`, `2E-50`).
fn decfloat_text(negative: bool, coef: u128, exp: i64) -> Option<String> {
    if coef == 0 {
        return Some("0".to_string());
    }
    let (mut coef, mut exp) = (coef, exp);
    let n = digits_u128(coef);
    if n > DECFLOAT_DIGITS {
        let drop = n - DECFLOAT_DIGITS;
        let div = 10u128.pow(drop);
        let (q, r) = (coef / div, coef % div);
        coef = if r >= div / 2 { q + 1 } else { q };
        exp = exp.checked_add(i64::from(drop))?;
    }
    while coef.is_multiple_of(10) {
        coef /= 10;
        exp = exp.checked_add(1)?;
    }
    let d = coef.to_string();
    let n = i64::try_from(d.len()).ok()?;
    let adjusted = exp.checked_add(n - 1)?;
    if !(DECFLOAT_MIN_ADJUSTED..=DECFLOAT_MAX_ADJUSTED).contains(&adjusted) {
        return None;
    }
    let sign = if negative { "-" } else { "" };
    let max = i64::from(DECFLOAT_DIGITS);
    if exp >= 0 && n + exp <= max {
        return Some(format!(
            "{sign}{d}{}",
            "0".repeat(usize::try_from(exp).ok()?)
        ));
    }
    if exp < 0 {
        let frac = -exp;
        if n > frac {
            let (int, f) = d.split_at(usize::try_from(n - frac).ok()?);
            return Some(format!("{sign}{int}.{f}"));
        }
        if frac <= max {
            let zeros = usize::try_from(frac - n).ok()?;
            return Some(format!("{sign}0.{}{d}", "0".repeat(zeros)));
        }
    }
    let mantissa = if d.len() > 1 {
        format!("{}.{}", &d[..1], &d[1..])
    } else {
        d
    };
    let esign = if adjusted < 0 { '-' } else { '+' };
    Some(format!(
        "{sign}{mantissa}E{esign}{}",
        adjusted.unsigned_abs()
    ))
}

/// DECFLOAT 의 Arrow 칸 `Struct{exponent: Int16, significand: Binary}`(가수 = 큰 쪽 먼저 2의 보수, 16바이트 이하)
/// → JSON 셀과 같은 10진 글. 모양이 다르면 None.
fn decfloat_from_arrow(array: &dyn Array, row: usize) -> Option<String> {
    let s = array.as_struct_opt()?;
    if s.num_columns() != 2 {
        return None;
    }
    let exp = int_at(struct_child(s, "exponent", 0)?, row)?;
    let sig = struct_child(s, "significand", 1)?;
    let bytes = match sig.data_type() {
        DataType::Binary => sig.as_binary::<i32>().value(row),
        DataType::LargeBinary => sig.as_binary::<i64>().value(row),
        _ => return None,
    };
    if bytes.is_empty() || bytes.len() > 16 {
        return None;
    }
    // 부호 채움으로 16바이트까지 늘려 i128 로 읽는다.
    let fill = if bytes[0] & 0x80 != 0 { 0xFF } else { 0x00 };
    let mut full = [fill; 16];
    full[16 - bytes.len()..].copy_from_slice(bytes);
    let v = i128::from_be_bytes(full);
    decfloat_text(v < 0, v.unsigned_abs(), i64::try_from(exp).ok()?)
}

/// VECTOR 원소 형(rowtype `fields[0].type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VecElem {
    Int,
    Float,
}

fn vec_elem(col: &RowType) -> Option<VecElem> {
    match col.vector_element()? {
        "fixed" => Some(VecElem::Int),
        "real" => Some(VecElem::Float),
        _ => None,
    }
}

/// f32 원소 → JSON 수: f32 의 가장 짧은 10진 글을 f64 로 읽은 값(`0.1f32` 는 `0.1`, 정수 글 `4` 도 4.0).
fn f32_json(v: f32) -> Option<serde_json::Value> {
    let x: f64 = format!("{v}").parse().ok()?;
    serde_json::Number::from_f64(x).map(serde_json::Value::Number)
}

/// 차원 검사: rowtype 의 `vectorDimension` 과 원소 수가 다르면 false(조용히 자르거나 채우지 않는다).
fn dimension_ok(col: &RowType, len: usize) -> bool {
    col.vector_dimension
        .is_none_or(|n| usize::try_from(n).is_ok_and(|n| n == len))
}

/// VECTOR JSON 셀(`[1,-2,3]`·`[4,0.5]`) → 원소 형대로 고른 JSON 배열. 차원·원소 형이 맞지 않으면 None.
///
/// 원소 글을 바로 i32·f32 로 읽는다(f64 를 거치면 두 번 반올림될 수 있다). 원소 형을 모르면 읽은 JSON 배열 그대로.
fn vector_from_json(col: &RowType, text: &str) -> Option<Value> {
    let Some(elem) = vec_elem(col) else {
        let parsed: serde_json::Value = serde_json::from_str(text).ok()?;
        return (dimension_ok(col, parsed.as_array()?.len())).then_some(Value::Variant(parsed));
    };
    let inner = text.trim().strip_prefix('[')?.strip_suffix(']')?.trim();
    let tokens: Vec<&str> = if inner.is_empty() {
        Vec::new()
    } else {
        inner.split(',').map(str::trim).collect()
    };
    if !dimension_ok(col, tokens.len()) {
        return None;
    }
    let out = tokens
        .iter()
        .map(|t| match elem {
            VecElem::Int => t.parse::<i32>().ok().map(serde_json::Value::from),
            VecElem::Float => t
                .parse::<f32>()
                .ok()
                .filter(|f| f.is_finite())
                .and_then(f32_json),
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Value::Variant(serde_json::Value::Array(out)))
}

/// VECTOR Arrow 칸(`FixedSizeList<Int32|Float32>`, 또는 JSON 글) → JSON 셀과 같은 값.
fn vector_from_arrow(col: &RowType, array: &dyn Array, row: usize) -> Option<Value> {
    if let Some(text) = text_at(array, row) {
        return vector_from_json(col, &text);
    }
    let list = array.as_fixed_size_list_opt()?;
    let values = list.value(row);
    if !dimension_ok(col, values.len()) || values.null_count() > 0 {
        return None;
    }
    let out: Vec<serde_json::Value> = match values.data_type() {
        DataType::Int32 => {
            if vec_elem(col).is_some_and(|e| e != VecElem::Int) {
                return None;
            }
            let a = values.as_primitive::<Int32Type>();
            (0..a.len())
                .map(|i| serde_json::Value::from(a.value(i)))
                .collect()
        }
        DataType::Float32 => {
            if vec_elem(col).is_some_and(|e| e != VecElem::Float) {
                return None;
            }
            let a = values.as_primitive::<Float32Type>();
            (0..a.len())
                .map(|i| f32_json(a.value(i)))
                .collect::<Option<_>>()?
        }
        _ => return None,
    };
    Some(Value::Variant(serde_json::Value::Array(out)))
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
        Kind::Text | Kind::Other | Kind::Decfloat => Value::Text(text.to_string()),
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
        Kind::Vector => vector_from_json(col, text).ok_or_else(|| bad(col, text))?,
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
        Kind::Decfloat => Value::Text(match text_at(array, row) {
            Some(t) => t,
            None => decfloat_from_arrow(array, row).ok_or_else(unread)?,
        }),
        Kind::Vector => vector_from_arrow(col, array, row).ok_or_else(unread)?,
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

    #[test]
    fn decfloat_text_follows_the_server_rules() {
        let t = |neg: bool, coef: u128, exp: i64| decfloat_text(neg, coef, exp).unwrap();
        assert_eq!(t(false, 0, 5), "0");
        assert_eq!(t(false, 3, -1), "0.3");
        assert_eq!(t(false, 150, -2), "1.5", "trailing zeros are dropped");
        assert_eq!(t(true, 1225, -3), "-1.225");
        assert_eq!(t(false, 1, -3), "0.001");
        assert_eq!(t(false, 1, 3), "1000");
        assert_eq!(t(false, 1, 200), "1E+200");
        assert_eq!(t(false, 2, -50), "2E-50");
        assert_eq!(t(true, 15, 39), "-1.5E+40");
        assert_eq!(t(false, 1, 37), format!("1{}", "0".repeat(37)), "38 digits");
        assert_eq!(t(false, 1, 38), "1E+38", "39 digits");
        assert_eq!(t(false, 1, -38), format!("0.{}1", "0".repeat(37)));
        assert_eq!(t(false, 1, -39), "1E-39");
        let third = "3".repeat(38).parse::<u128>().unwrap();
        assert_eq!(t(false, third, -38), format!("0.{}", "3".repeat(38)));
        let nines = "9".repeat(38).parse::<u128>().unwrap();
        assert_eq!(t(false, nines, 0), "9".repeat(38));
        // 39자리 계수는 0 에서 먼 쪽으로 반올림해 38자리로.
        let n39 = "1".repeat(38).parse::<u128>().unwrap() * 10 + 5;
        assert_eq!(t(false, n39, -1), format!("{}2", "1".repeat(37)));
        assert_eq!(
            t(false, i128::MAX.unsigned_abs(), 0),
            "1.7014118346046923173168730371588410573E+38"
        );
        // 지수 범위를 넘으면 읽지 않는다.
        assert!(decfloat_text(false, 1, 32_768).is_none());
        assert!(decfloat_text(false, 1, -32_732).is_none());
        assert_eq!(t(false, 1, 32_767), "1E+32767");
    }

    #[test]
    fn decfloat_cells_are_decimal_text() {
        use arrow::array::{ArrayRef, BinaryArray, Int16Array, LargeBinaryArray, StructArray};
        use arrow::datatypes::Field;
        use std::sync::Arc;
        let r = rt("decfloat", None);
        assert_eq!(Kind::of(&r), Kind::Decfloat);
        assert_eq!(
            json_cell(&r, Kind::Decfloat, Some("1E+200")).unwrap(),
            Value::Text("1E+200".into())
        );
        let neg38 = (-12_345_678_901_234_567_890_123_456_789_012_345_678i128).to_be_bytes();
        let st = StructArray::from(vec![
            (
                Arc::new(Field::new("exponent", DataType::Int16, false)),
                Arc::new(Int16Array::from(vec![-1, 39, 200, -50, 0, 0, 0])) as ArrayRef,
            ),
            (
                Arc::new(Field::new("significand", DataType::Binary, false)),
                Arc::new(BinaryArray::from(vec![
                    &[3u8][..],
                    &[0xF1u8][..],
                    &[1u8][..],
                    &[2u8][..],
                    &neg38[..],
                    &[0u8][..],
                    &[0u8][..],
                ])) as ArrayRef,
            ),
        ]);
        let want = [
            "0.3",
            "-1.5E+40",
            "1E+200",
            "2E-50",
            "-12345678901234567890123456789012345678",
            "0",
        ];
        for (row, w) in want.iter().enumerate() {
            assert_eq!(
                arrow_cell(&r, Kind::Decfloat, &st, row).unwrap(),
                Value::Text((*w).into()),
                "row {row}"
            );
        }
        // 가수가 LargeBinary 여도, 텍스트 열로 와도 같은 글.
        let large = StructArray::from(vec![
            (
                Arc::new(Field::new("exponent", DataType::Int16, false)),
                Arc::new(Int16Array::from(vec![-2])) as ArrayRef,
            ),
            (
                Arc::new(Field::new("significand", DataType::LargeBinary, false)),
                Arc::new(LargeBinaryArray::from(vec![&[0x00u8, 0x96][..]])) as ArrayRef,
            ),
        ]);
        assert_eq!(
            arrow_cell(&r, Kind::Decfloat, &large, 0).unwrap(),
            Value::Text("1.5".into())
        );
        let text: ArrayRef = Arc::new(arrow::array::StringArray::from(vec!["0.1"]));
        assert_eq!(
            arrow_cell(&r, Kind::Decfloat, text.as_ref(), 0).unwrap(),
            Value::Text("0.1".into())
        );
        // 가수가 비었거나 16바이트를 넘으면, 또는 다른 모양이면 오류(틀린 값을 만들지 않는다).
        let bad_sig = StructArray::from(vec![
            (
                Arc::new(Field::new("exponent", DataType::Int16, false)),
                Arc::new(Int16Array::from(vec![0, 0])) as ArrayRef,
            ),
            (
                Arc::new(Field::new("significand", DataType::Binary, false)),
                Arc::new(BinaryArray::from(vec![&[][..], &[1u8; 17][..]])) as ArrayRef,
            ),
        ]);
        assert!(arrow_cell(&r, Kind::Decfloat, &bad_sig, 0).is_err());
        assert!(arrow_cell(&r, Kind::Decfloat, &bad_sig, 1).is_err());
        assert!(arrow_cell(&r, Kind::Decfloat, &Int16Array::from(vec![1]), 0).is_err());
    }

    /// 서버가 쓰는 꼴의 VECTOR JSON 글(원소마다 i32·f32 의 가장 짧은 글)과 Arrow `FixedSizeList` 가 같은 값으로 읽힌다.
    #[test]
    fn vector_cells_read_the_same_from_json_and_arrow() {
        use arrow::array::{ArrayRef, FixedSizeListArray, Float32Array, Int32Array};
        use arrow::datatypes::Field;
        use std::sync::Arc;
        let vrt = |elem: &str, n: u32| -> RowType {
            serde_json::from_value(serde_json::json!({
                "name": "V", "type": "vector", "nullable": true, "vectorDimension": n,
                "fields": [{"name": "", "type": elem, "nullable": false}]
            }))
            .unwrap()
        };
        let list = |item: ArrayRef, n: i32| -> FixedSizeListArray {
            let ty = item.data_type().clone();
            FixedSizeListArray::new(Arc::new(Field::new("item", ty, false)), n, item, None)
        };
        // 서버의 글 꼴: `[` + 원소의 Display 글을 `,` 로 + `]`.
        fn text_of<T: std::fmt::Display>(xs: &[T]) -> String {
            let parts: Vec<String> = xs.iter().map(|x| format!("{x}")).collect();
            format!("[{}]", parts.join(","))
        }
        let floats = [4.0f32, 0.5, 0.1, -0.25, 1e-7, 3.402_823_5e38];
        let fl = list(Arc::new(Float32Array::from(floats.to_vec())), 2);
        let r = vrt("real", 2);
        assert_eq!(Kind::of(&r), Kind::Vector);
        let want = [
            serde_json::json!([4.0, 0.5]),
            serde_json::json!([0.1, -0.25]),
            serde_json::json!([1e-7, 3.402_823_5e38]),
        ];
        for (row, w) in want.iter().enumerate() {
            let text = text_of(&floats[row * 2..row * 2 + 2]);
            let from_json = json_cell(&r, Kind::Vector, Some(&text)).unwrap();
            let from_arrow = arrow_cell(&r, Kind::Vector, &fl, row).unwrap();
            assert_eq!(from_json, from_arrow, "{text}");
            assert_eq!(from_json, Value::Variant(w.clone()), "{text}");
        }
        assert_eq!(
            text_of(&floats[..2]),
            "[4,0.5]",
            "a whole FLOAT is written as `4`"
        );
        let ints = [1, -2, i32::MAX, 7, i32::MIN, 0];
        let il = list(Arc::new(Int32Array::from(ints.to_vec())), 3);
        let r = vrt("fixed", 3);
        for row in 0..2 {
            let text = text_of(&ints[row * 3..row * 3 + 3]);
            let want = Value::Variant(serde_json::json!(ints[row * 3..row * 3 + 3]));
            assert_eq!(json_cell(&r, Kind::Vector, Some(&text)).unwrap(), want);
            assert_eq!(arrow_cell(&r, Kind::Vector, &il, row).unwrap(), want);
        }
        // 차원·원소 형이 rowtype 과 다르면 오류(자르거나 채우지 않는다).
        assert!(json_cell(&r, Kind::Vector, Some("[1,2]")).is_err());
        assert!(json_cell(&r, Kind::Vector, Some("[1,2,3,4]")).is_err());
        assert!(json_cell(&r, Kind::Vector, Some("[1,2,3.5]")).is_err());
        assert!(json_cell(&r, Kind::Vector, Some("[1,2,2147483648]")).is_err());
        assert!(json_cell(&r, Kind::Vector, Some("1,2,3")).is_err());
        assert!(arrow_cell(&vrt("real", 3), Kind::Vector, &il, 0).is_err());
        assert!(arrow_cell(&vrt("fixed", 3), Kind::Vector, &fl, 0).is_err());
        assert!(arrow_cell(&vrt("fixed", 2), Kind::Vector, &il, 0).is_err());
        assert_eq!(json_cell(&r, Kind::Vector, None).unwrap(), Value::Null);
        // 원소 형을 모르면 읽은 JSON 배열 그대로(차원은 여전히 검사).
        let bare = rt("vector", None);
        assert_eq!(
            json_cell(&bare, Kind::Vector, Some("[1, 2.5]")).unwrap(),
            Value::Variant(serde_json::json!([1, 2.5]))
        );
        assert!(json_cell(&bare, Kind::Vector, Some("{}")).is_err());
        // VECTOR 가 텍스트 열로 오면 JSON 글로 읽는다.
        let as_text: ArrayRef = Arc::new(arrow::array::StringArray::from(vec!["[4,0.1]"]));
        assert_eq!(
            arrow_cell(&vrt("real", 2), Kind::Vector, as_text.as_ref(), 0).unwrap(),
            Value::Variant(serde_json::json!([4.0, 0.1]))
        );
    }
}
