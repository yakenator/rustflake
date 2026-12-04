//! Query results: columns, rows, Arrow batches, affected-row counts.
//!
//! 질의 결과. 응답 `data` 의 모양: `rowtype`, `rowset`(JSON 셀) 또는 `rowsetBase64`(Arrow IPC 스트림, 빈 결과는 ""),
//! `queryResultFormat`, `total`, `chunks`(있으면 `[{url, rowCount, …}]`)와 `chunkHeaders`, `stats`(DML).

use std::collections::BTreeMap;
use std::sync::Arc;

use arrow::record_batch::RecordBatch;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Deserialize;

use crate::decode::{arrow_cell, json_cell, Kind};
use crate::rowtype::RowType;
use crate::value::Value;
use crate::{Error, Result};

/// One result column.
///
/// The struct is `#[non_exhaustive]`: the server may describe more about a column in later releases, and new fields
/// can be added without breaking your code. Columns come from [`QueryResult::columns`] and [`Row::columns`]; to make
/// one yourself (for example in a test), start from [`Column::new`] and set the public fields.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Column {
    /// Column name.
    pub name: String,
    /// Server type name, lower case (`fixed`, `text`, `timestamp_tz`, `vector`, `decfloat`, …).
    pub type_name: String,
    /// Precision of a NUMBER (38 for a DECFLOAT).
    pub precision: Option<u32>,
    /// Scale of a NUMBER; fractional-second digits of a TIME or TIMESTAMP.
    pub scale: Option<u32>,
    /// Maximum length of a text or binary column.
    pub length: Option<u64>,
    /// Whether the column can be NULL.
    pub nullable: bool,
    /// Extended type name (rowtype `extTypeName`), for types that `type_name` alone does not tell apart:
    /// `GEOGRAPHY` and `GEOMETRY` (their values arrive as `object`, `text` or `binary` depending on the output
    /// format), `FILE`. `None` for other columns.
    pub ext_type_name: Option<String>,
    /// Dimension of a VECTOR column (rowtype `vectorDimension`); `None` for other columns.
    pub vector_dimension: Option<u32>,
    /// Element type of a VECTOR column (`fixed` for INT, `real` for FLOAT); `None` for other columns.
    pub vector_element: Option<String>,
}

impl Column {
    /// A nullable column with only a name and a server type name; every other field is `None`.
    pub fn new(name: impl Into<String>, type_name: impl Into<String>) -> Self {
        Column {
            name: name.into(),
            type_name: type_name.into(),
            precision: None,
            scale: None,
            length: None,
            nullable: true,
            ext_type_name: None,
            vector_dimension: None,
            vector_element: None,
        }
    }
}

impl From<&RowType> for Column {
    fn from(r: &RowType) -> Self {
        Column {
            name: r.name.clone(),
            type_name: r.type_name.clone(),
            precision: r.precision,
            scale: r.scale,
            length: r.length,
            nullable: r.nullable,
            ext_type_name: r.ext_type_name.clone(),
            vector_dimension: r.vector_dimension,
            vector_element: r.vector_element().map(str::to_string),
        }
    }
}

/// One result row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    columns: Arc<[Column]>,
    values: Vec<Value>,
}

impl Row {
    /// Number of values.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether the row has no values.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Value by position (0-based).
    pub fn get(&self, index: usize) -> Option<&Value> {
        self.values.get(index)
    }

    /// Value by column name (exact match first, then case-insensitive).
    pub fn get_by_name(&self, name: &str) -> Option<&Value> {
        let i = self
            .columns
            .iter()
            .position(|c| c.name == name)
            .or_else(|| {
                self.columns
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(name))
            })?;
        self.values.get(i)
    }

    /// All values.
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// Takes the values out.
    pub fn into_values(self) -> Vec<Value> {
        self.values
    }

    /// Column information.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }
}

/// The format the server chose for a statement's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireFormat {
    /// JSON cells.
    Json,
    /// Arrow IPC.
    Arrow,
}

/// The result of one statement.
#[derive(Debug, Clone)]
pub struct QueryResult {
    /// Server query id.
    pub query_id: String,
    /// Statement type number (`statementTypeId` — SELECT 0x1000, INSERT 0x3100, …).
    pub statement_type_id: i64,
    /// Column information.
    pub columns: Arc<[Column]>,
    /// Rows (including every downloaded chunk).
    pub rows: Vec<Row>,
    /// The format the server chose.
    pub format: WireFormat,
    /// For Arrow results, the record batches as the server sent them (with field metadata). Empty for JSON.
    pub batches: Vec<RecordBatch>,
    /// For DML, the affected rows (inserted + updated + deleted).
    pub rows_affected: Option<u64>,
}

impl QueryResult {
    /// The first value of the first row.
    pub fn scalar(&self) -> Option<&Value> {
        self.rows.first().and_then(|r| r.get(0))
    }
}

/// 응답 `data` 중 결과에 필요한 칸.
#[derive(Debug, Deserialize)]
pub(crate) struct ResultData {
    #[serde(rename = "queryId", default)]
    pub query_id: String,
    #[serde(rename = "statementTypeId", default)]
    pub statement_type_id: i64,
    #[serde(default)]
    pub rowtype: Vec<RowType>,
    #[serde(default)]
    pub rowset: Vec<Vec<Option<String>>>,
    #[serde(rename = "rowsetBase64", default)]
    pub rowset_base64: Option<String>,
    #[serde(rename = "queryResultFormat", default)]
    pub query_result_format: Option<String>,
    #[serde(default)]
    pub chunks: Option<Vec<ChunkRef>>,
    #[serde(rename = "chunkHeaders", default)]
    pub chunk_headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub stats: Option<Stats>,
    #[serde(rename = "finalDatabaseName", default)]
    pub final_database_name: Option<String>,
    #[serde(rename = "finalSchemaName", default)]
    pub final_schema_name: Option<String>,
    #[serde(rename = "finalWarehouseName", default)]
    pub final_warehouse_name: Option<String>,
    #[serde(rename = "finalRoleName", default)]
    pub final_role_name: Option<String>,
}

/// 원격 조각 안내.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ChunkRef {
    pub url: String,
    #[serde(rename = "rowCount", default)]
    pub row_count: u64,
}

/// DML 통계.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Stats {
    #[serde(rename = "numRowsInserted", default)]
    inserted: u64,
    #[serde(rename = "numRowsUpdated", default)]
    updated: u64,
    #[serde(rename = "numRowsDeleted", default)]
    deleted: u64,
}

impl ResultData {
    pub(crate) fn format(&self) -> WireFormat {
        match self.query_result_format.as_deref() {
            Some(f) if f.eq_ignore_ascii_case("arrow") => WireFormat::Arrow,
            _ => WireFormat::Json,
        }
    }
}

/// Arrow IPC 스트림 바이트 → 레코드 묶음.
pub(crate) fn read_ipc(bytes: &[u8]) -> Result<Vec<RecordBatch>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let reader = arrow::ipc::reader::StreamReader::try_new(std::io::Cursor::new(bytes), None)
        .map_err(|e| Error::protocol(format!("Arrow stream: {e}")))?;
    reader
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::protocol(format!("Arrow batch: {e}")))
}

/// 첫 부분의 Arrow(base64).
pub(crate) fn inline_batches(data: &ResultData) -> Result<Vec<RecordBatch>> {
    match data.rowset_base64.as_deref() {
        None | Some("") => Ok(Vec::new()),
        Some(b64) => {
            let bytes = STANDARD
                .decode(b64.as_bytes())
                .map_err(|e| Error::protocol(format!("rowsetBase64 is not base64: {e}")))?;
            read_ipc(&bytes)
        }
    }
}

/// JSON 조각 본문(바깥 대괄호 없는 행들) → 행 셀.
pub(crate) fn json_chunk_rows(body: &[u8]) -> Result<Vec<Vec<Option<String>>>> {
    let mut wrapped = Vec::with_capacity(body.len() + 2);
    wrapped.push(b'[');
    wrapped.extend_from_slice(body);
    wrapped.push(b']');
    serde_json::from_slice(&wrapped).map_err(|e| Error::protocol(format!("JSON chunk: {e}")))
}

/// 행 만들기 도우미(열 정보와 형 판정을 한 번만).
pub(crate) struct RowBuilder {
    pub rowtype: Vec<RowType>,
    kinds: Vec<Kind>,
    pub columns: Arc<[Column]>,
}

impl RowBuilder {
    pub(crate) fn new(rowtype: Vec<RowType>) -> Self {
        let kinds = rowtype.iter().map(Kind::of).collect();
        let columns: Arc<[Column]> = rowtype.iter().map(Column::from).collect::<Vec<_>>().into();
        RowBuilder {
            rowtype,
            kinds,
            columns,
        }
    }

    pub(crate) fn json_rows(
        &self,
        rows: Vec<Vec<Option<String>>>,
        out: &mut Vec<Row>,
    ) -> Result<()> {
        for cells in rows {
            if cells.len() != self.rowtype.len() {
                return Err(Error::protocol(format!(
                    "a row has {} cells but the result has {} columns",
                    cells.len(),
                    self.rowtype.len()
                )));
            }
            let mut values = Vec::with_capacity(cells.len());
            for ((rt, kind), c) in self.rowtype.iter().zip(&self.kinds).zip(cells.iter()) {
                values.push(json_cell(rt, *kind, c.as_deref())?);
            }
            out.push(Row {
                columns: self.columns.clone(),
                values,
            });
        }
        Ok(())
    }

    pub(crate) fn arrow_rows(&self, batch: &RecordBatch, out: &mut Vec<Row>) -> Result<()> {
        if batch.num_columns() != self.rowtype.len() {
            return Err(Error::protocol(format!(
                "an Arrow batch has {} columns but the result has {}",
                batch.num_columns(),
                self.rowtype.len()
            )));
        }
        for row in 0..batch.num_rows() {
            let mut values = Vec::with_capacity(batch.num_columns());
            for (i, (rt, kind)) in self.rowtype.iter().zip(&self.kinds).enumerate() {
                values.push(arrow_cell(rt, *kind, batch.column(i).as_ref(), row)?);
            }
            out.push(Row {
                columns: self.columns.clone(),
                values,
            });
        }
        Ok(())
    }
}

/// DML 영향 행 수: `stats` 가 있으면 그 합, 없으면 DML(0x3000..0x3FFF)의 첫 행 숫자 칸 합.
pub(crate) fn rows_affected(
    statement_type_id: i64,
    stats: Option<Stats>,
    rows: &[Row],
) -> Option<u64> {
    if let Some(s) = stats {
        return Some(s.inserted + s.updated + s.deleted);
    }
    if !(0x3000..0x4000).contains(&statement_type_id) {
        return None;
    }
    let first = rows.first()?;
    let mut sum: u64 = 0;
    for v in first.values() {
        if let Some(n) = v.as_i64() {
            sum = sum.saturating_add(u64::try_from(n).unwrap_or(0));
        }
    }
    Some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rowtype(name: &str, ty: &str, scale: Option<u32>) -> serde_json::Value {
        json!({"name": name, "type": ty, "precision": null, "scale": scale, "length": null, "byteLength": null,
               "nullable": true, "fixed": false, "database": "", "schema": "", "table": "", "collation": null})
    }

    #[test]
    fn json_result_and_chunks_decode() {
        let data: ResultData = serde_json::from_value(json!({
            "queryId": "q1", "statementTypeId": 4096, "queryResultFormat": "json",
            "rowtype": [rowtype("ID", "fixed", Some(0)), rowtype("NAME", "text", None)],
            "rowset": [["1", "alpha"], ["2", null]], "total": 4,
            "chunks": [{"url": "https://chunks.example.com/t", "rowCount": 2, "uncompressedSize": 9, "compressedSize": 9}],
            "chunkHeaders": {}
        }))
        .unwrap();
        assert_eq!(data.format(), WireFormat::Json);
        let b = RowBuilder::new(data.rowtype.clone());
        let mut rows = Vec::new();
        b.json_rows(data.rowset, &mut rows).unwrap();
        b.json_rows(
            json_chunk_rows(br#"["3","gamma"],["4","delta"]"#).unwrap(),
            &mut rows,
        )
        .unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[3].get_by_name("name").and_then(Value::as_str),
            Some("delta")
        );
        assert!(rows[1].get(1).unwrap().is_null());
        assert_eq!(data.chunks.unwrap()[0].row_count, 2);
        assert!(b
            .json_rows(vec![vec![Some("1".into())]], &mut rows)
            .is_err());
    }

    #[test]
    fn arrow_result_written_by_the_server_reads_back() {
        // YakLake 서버의 결과 인코더가 실제로 만든 응답(첫 부분 1행 + 조각 2개, 각 1행)을 그대로 담은 고정 자료를 읽는다.
        let mut fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/arrow_result.json")).unwrap();
        let bodies: Vec<Vec<u8>> = fixture["__chunk_bodies_base64"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| STANDARD.decode(b.as_str().unwrap()).unwrap())
            .collect();
        fixture
            .as_object_mut()
            .unwrap()
            .remove("__chunk_bodies_base64");
        let data: ResultData = serde_json::from_value(fixture).unwrap();
        assert_eq!(data.format(), WireFormat::Arrow);
        assert_eq!(data.chunks.as_ref().map(Vec::len), Some(2));
        let b = RowBuilder::new(data.rowtype.clone());
        let mut rows = Vec::new();
        for batch in inline_batches(&data).unwrap() {
            b.arrow_rows(&batch, &mut rows).unwrap();
        }
        for body in &bodies {
            for batch in read_ipc(body).unwrap() {
                b.arrow_rows(&batch, &mut rows).unwrap();
            }
        }
        let ids: Vec<i64> = rows
            .iter()
            .map(|r| r.get(0).unwrap().as_i64().unwrap())
            .collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert!(rows[1].get(1).unwrap().is_null());
        assert_eq!(rows[2].get(1).unwrap().as_str(), Some("c"));
        assert_eq!(b.columns[1].length, Some(16));
    }

    #[test]
    fn columns_carry_ext_type_and_vector_shape() {
        let data: ResultData = serde_json::from_value(json!({
            "queryId": "q2", "statementTypeId": 4096, "queryResultFormat": "json",
            "rowtype": [
                {"name": "G", "type": "object", "nullable": true, "extTypeName": "GEOGRAPHY"},
                {"name": "V", "type": "vector", "nullable": true, "vectorDimension": 2,
                 "fields": [{"name": "", "type": "real", "nullable": false}]},
                {"name": "D", "type": "decfloat", "precision": 38, "nullable": true}
            ],
            "rowset": [["{\"type\": \"Point\", \"coordinates\": [1, 2]}", "[4,0.1]", "1E+200"]],
            "total": 1
        }))
        .unwrap();
        let b = RowBuilder::new(data.rowtype.clone());
        let mut rows = Vec::new();
        b.json_rows(data.rowset, &mut rows).unwrap();
        let cols = rows[0].columns();
        assert_eq!(cols[0].ext_type_name.as_deref(), Some("GEOGRAPHY"));
        assert_eq!(cols[0].vector_dimension, None);
        assert_eq!(cols[1].vector_dimension, Some(2));
        assert_eq!(cols[1].vector_element.as_deref(), Some("real"));
        assert_eq!(cols[1].ext_type_name, None);
        assert_eq!(cols[2].precision, Some(38));
        assert_eq!(
            rows[0].values(),
            &[
                Value::Variant(json!({"type": "Point", "coordinates": [1, 2]})),
                Value::Variant(json!([4.0, 0.1])),
                Value::Text("1E+200".into()),
            ]
        );
        let mut c = Column::new("X", "fixed");
        c.precision = Some(10);
        assert!(c.nullable && c.scale.is_none() && c.ext_type_name.is_none());
    }

    #[test]
    fn affected_rows() {
        let b = RowBuilder::new(vec![serde_json::from_value(rowtype(
            "number of rows inserted",
            "fixed",
            Some(0),
        ))
        .unwrap()]);
        let mut rows = Vec::new();
        b.json_rows(vec![vec![Some("3".into())]], &mut rows)
            .unwrap();
        assert_eq!(rows_affected(0x3100, None, &rows), Some(3));
        assert_eq!(rows_affected(0x1000, None, &rows), None);
        let s: Stats = serde_json::from_value(
            json!({"numRowsInserted": 1, "numRowsUpdated": 2, "numRowsDeleted": 3}),
        )
        .unwrap();
        assert_eq!(rows_affected(0x3400, Some(s), &[]), Some(6));
    }
}
