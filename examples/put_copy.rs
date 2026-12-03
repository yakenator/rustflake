//! PUT + COPY: uploads local CSV files to a table stage and loads them with `COPY INTO` (YakLake).
//!
//! `cargo run --example put_copy -- /path/to/rows.csv` — the file needs two columns (`ID`, `NAME`) without a header.
//! The table name is `RUSTFLAKE_EXAMPLE_TABLE` (default `EXAMPLE_LOAD`); the example drops it at the end.
//! `PUT` to stages that need client-side encryption is not supported yet (the client stops before uploading).
//!
//! PUT + COPY: 로컬 CSV 를 표 스테이지에 올리고 `COPY INTO` 로 싣는다(YakLake). 파일은 머리줄 없는 두 열(ID, NAME).

mod support;

use rustflake_client::Connection;

#[tokio::main(flavor = "current_thread")]
async fn main() -> rustflake_client::Result<()> {
    let file = std::env::args()
        .nth(1)
        .expect("usage: put_copy <local csv file>");
    let path = std::fs::canonicalize(&file).expect("the local file exists");
    let table =
        std::env::var("RUSTFLAKE_EXAMPLE_TABLE").unwrap_or_else(|_| "EXAMPLE_LOAD".to_string());
    let conn = Connection::connect(support::config_from_env()).await?;
    conn.execute(
        &format!("CREATE OR REPLACE TABLE {table} (ID INT, NAME STRING)"),
        (),
    )
    .await?;
    // 작은따옴표는 SQL 글 안에서 두 번 쓴다.
    let local = path.display().to_string().replace('\'', "''");
    let put = conn
        .query(
            &format!("PUT 'file://{local}' @%{table} OVERWRITE = TRUE"),
            (),
        )
        .await?;
    for row in &put.rows {
        // source · target · source_size · target_size · source_compression · target_compression · status · message
        let cells: Vec<String> = row.values().iter().map(ToString::to_string).collect();
        println!("PUT  {}", cells.join(" | "));
    }
    let copied = conn
        .query(
            &format!("COPY INTO {table} FROM @%{table} FILE_FORMAT = (TYPE = CSV)"),
            (),
        )
        .await?;
    for row in &copied.rows {
        let cells: Vec<String> = row.values().iter().map(ToString::to_string).collect();
        println!("COPY {}", cells.join(" | "));
    }
    let count = conn
        .query(&format!("SELECT COUNT(*) FROM {table}"), ())
        .await?;
    println!(
        "rows in {table}: {}",
        count.scalar().map(ToString::to_string).unwrap_or_default()
    );
    conn.execute(&format!("DROP TABLE {table}"), ()).await?;
    conn.close().await
}
