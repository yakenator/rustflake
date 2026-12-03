//! Binds: fills and reads a table with positional (`?`) and named (`:name`) binds inside a transaction. The table name
//! is `RUSTFLAKE_EXAMPLE_TABLE` (default `EXAMPLE_PEOPLE`); the example drops it at the end.
//!
//! 바인드: 위치(`?`)·이름(`:name`) 바인드로 표를 채우고 읽는다(트랜잭션 안에서, 끝에 표를 지운다).

mod support;

use rustflake_client::{params, Connection, Decimal, Param, Params};

#[tokio::main(flavor = "current_thread")]
async fn main() -> rustflake_client::Result<()> {
    let table =
        std::env::var("RUSTFLAKE_EXAMPLE_TABLE").unwrap_or_else(|_| "EXAMPLE_PEOPLE".to_string());
    let conn = Connection::connect(support::config_from_env()).await?;
    conn.execute(
        &format!(
            "CREATE OR REPLACE TABLE {table} (ID INT, NAME STRING, SCORE NUMBER(5,2), JOINED DATE)"
        ),
        (),
    )
    .await?;
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 2).expect("valid date");
    conn.begin().await?;
    for (id, name, score) in [(1, "kim", 91.5), (2, "lee", 78.25), (3, "park", 88.0)] {
        let score = Decimal::new((score * 100.0) as i128, 2);
        conn.execute(
            &format!("INSERT INTO {table} VALUES (?, ?, ?, ?)"),
            params![id, name, score, day],
        )
        .await?;
    }
    conn.commit().await?;
    let found = conn
        .query(
            &format!("SELECT ID, NAME, SCORE FROM {table} WHERE SCORE > :min ORDER BY ID"),
            Params::named([("min", Param::from(Decimal::new(80, 0)))]),
        )
        .await?;
    for row in &found.rows {
        println!(
            "{} {} {}",
            row.get(0).unwrap(),
            row.get(1).unwrap(),
            row.get_by_name("SCORE").unwrap()
        );
    }
    conn.execute(&format!("DROP TABLE {table}"), ()).await?;
    conn.close().await
}
