//! Run one query and print it as a table: `cargo run --example query -- "SELECT …"`
//!
//! 질의 하나를 돌리고 표로 찍는다.

mod support;

use rustflake_client::Connection;

#[tokio::main(flavor = "current_thread")]
async fn main() -> rustflake_client::Result<()> {
    let sql = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "SELECT CURRENT_TIMESTAMP()".to_string());
    let conn = Connection::connect(support::config_from_env()).await?;
    let result = conn.query(&sql, ()).await?;
    let header: Vec<String> = result
        .columns
        .iter()
        .map(|c| format!("{} ({})", c.name, c.type_name))
        .collect();
    println!("{}", header.join(" | "));
    for row in &result.rows {
        let cells: Vec<String> = row.values().iter().map(ToString::to_string).collect();
        println!("{}", cells.join(" | "));
    }
    println!(
        "-- {} rows · queryId {} · {:?}",
        result.rows.len(),
        result.query_id,
        result.format
    );
    conn.close().await
}
