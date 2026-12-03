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
    }
}
