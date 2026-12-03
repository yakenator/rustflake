//! Arrow: receives the record batches exactly as the server sent them and prints the schema (with field metadata) and
//! row counts: `cargo run --example arrow -- "SELECT …"`
//!
//! Arrow 받기: 서버가 보낸 레코드 묶음을 그대로 받아 스키마(필드 메타데이터 포함)와 행 수를 찍는다.

mod support;

use rustflake_client::Connection;

#[tokio::main(flavor = "current_thread")]
async fn main() -> rustflake_client::Result<()> {
    let sql = std::env::args().nth(1).unwrap_or_else(|| {
        "SELECT 1::NUMBER(10,2) AS AMOUNT, 'kiwi' AS NAME, CURRENT_TIMESTAMP() AS AT".to_string()
    });
    let conn = Connection::connect(support::config_from_env()).await?;
    let batches = conn.query_arrow(&sql, ()).await?;
    if let Some(first) = batches.first() {
        for field in first.schema().fields() {
            println!(
                "{} {} {:?}",
                field.name(),
                field.data_type(),
                field.metadata()
            );
        }
    }
    let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    println!("-- {} batches · {rows} rows", batches.len());
    conn.close().await
}
