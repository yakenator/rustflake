//! 결과 열 정보(응답 `data.rowtype` 의 항목) — 이 클라이언트가 읽는 칸만 둔다.
//!
//! 서버마다 더 싣는 칸(`byteLength`·`fixed`·`database`·`collation` …)이 있어도 무시하고, 빠진 칸은 기본값으로 둔다
//! (모르는 칸 때문에 결과를 읽지 못하는 일이 없게).

use serde::Deserialize;

/// rowtype 항목 하나.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct RowType {
    /// 열 이름.
    #[serde(default)]
    pub name: String,
    /// 소문자 형 이름(`fixed`·`text`·`timestamp_tz` …).
    #[serde(rename = "type", default)]
    pub type_name: String,
    /// NUMBER 의 전체 자릿수.
    #[serde(default)]
    pub precision: Option<u32>,
    /// NUMBER 의 소수 자릿수, TIME·TIMESTAMP 의 소수 초 자릿수.
    #[serde(default)]
    pub scale: Option<u32>,
    /// 글자·이진 최대 길이.
    #[serde(default)]
    pub length: Option<u64>,
    /// NULL 이 될 수 있는가(칸이 없으면 true — 모르면 NULL 을 허용하는 쪽으로).
    #[serde(default = "yes")]
    pub nullable: bool,
    /// 확장 형 이름(`extTypeName`): `GEOGRAPHY`·`GEOMETRY`·`FILE` 처럼 `type` 만으로는 가를 수 없는 형. 없으면 None.
    #[serde(rename = "extTypeName", default)]
    pub ext_type_name: Option<String>,
    /// VECTOR 의 차원(`vectorDimension`). VECTOR 가 아니면 None.
    #[serde(rename = "vectorDimension", default)]
    pub vector_dimension: Option<u32>,
    /// 안쪽 필드(`fields`): VECTOR 는 원소 하나(원소 형), 구조형 ARRAY·OBJECT·MAP 은 그 필드들. 없으면 None.
    #[serde(default)]
    pub fields: Option<Vec<FieldType>>,
}

/// rowtype `fields` 의 항목 하나 — 이 클라이언트는 형만 읽는다(이름·길이 같은 다른 칸은 무시).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct FieldType {
    /// 소문자 형 이름(`fixed`·`real` …).
    #[serde(rename = "type", default)]
    pub type_name: String,
}

impl RowType {
    /// VECTOR 열의 원소 형 이름(`fields` 의 첫 항목 — `fixed` = INT, `real` = FLOAT). VECTOR 가 아니거나 없으면 None.
    pub(crate) fn vector_element(&self) -> Option<&str> {
        if !self.type_name.eq_ignore_ascii_case("vector") {
            return None;
        }
        self.fields
            .as_ref()
            .and_then(|f| f.first())
            .map(|f| f.type_name.as_str())
    }
}

fn yes() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_keys_are_ignored_and_missing_ones_default() {
        let full: RowType = serde_json::from_value(serde_json::json!({
            "name": "AMOUNT", "type": "fixed", "precision": 10, "scale": 2, "length": null,
            "byteLength": null, "nullable": false, "fixed": false, "database": "D", "schema": "S",
            "table": "T", "collation": null, "somethingNew": [1, 2]
        }))
        .unwrap();
        assert_eq!(full.name, "AMOUNT");
        assert_eq!(full.type_name, "fixed");
        assert_eq!((full.precision, full.scale), (Some(10), Some(2)));
        assert!(!full.nullable);
        let bare: RowType =
            serde_json::from_value(serde_json::json!({"name": "C", "type": "text"})).unwrap();
        assert_eq!(bare.length, None);
        assert!(bare.nullable);
        assert_eq!(bare.ext_type_name, None);
        assert_eq!(bare.vector_dimension, None);
        assert_eq!(bare.fields, None);
        assert_eq!(bare.vector_element(), None);
    }

    #[test]
    fn ext_type_and_vector_shape_are_read() {
        let geo: RowType = serde_json::from_value(serde_json::json!({
            "name": "G", "type": "object", "nullable": true, "extTypeName": "GEOGRAPHY"
        }))
        .unwrap();
        assert_eq!(geo.ext_type_name.as_deref(), Some("GEOGRAPHY"));
        assert_eq!(geo.vector_element(), None);
        let vec: RowType = serde_json::from_value(serde_json::json!({
            "name": "V", "type": "vector", "nullable": true, "vectorDimension": 3,
            "fields": [{"name": "", "type": "real", "nullable": false, "length": null,
                        "precision": null, "scale": null}]
        }))
        .unwrap();
        assert_eq!(vec.vector_dimension, Some(3));
        assert_eq!(vec.vector_element(), Some("real"));
        // 구조형의 fields 는 VECTOR 원소가 아니다.
        let obj: RowType = serde_json::from_value(serde_json::json!({
            "name": "O", "type": "object", "fields": [{"name": "k", "type": "fixed"}]
        }))
        .unwrap();
        assert_eq!(obj.vector_element(), None);
    }
}
