//! Connect and print the session: `RUSTFLAKE_HOST=… RUSTFLAKE_USER=… RUSTFLAKE_PASSWORD=… cargo run --example connect`
//!
//! 접속하고 세션 정보를 찍는다.

mod support;

use rustflake_client::Connection;

#[tokio::main(flavor = "current_thread")]
async fn main() -> rustflake_client::Result<()> {
    let conn = Connection::connect(support::config_from_env()).await?;
    println!(
        "server {} · session {}",
        conn.server_version(),
        conn.session_id()
    );
    println!("{:?}", conn.session_info());
    let who = conn
        .query(
            "SELECT CURRENT_ACCOUNT(), CURRENT_USER(), CURRENT_ROLE()",
            (),
        )
        .await?;
    for row in &who.rows {
        let cells: Vec<String> = row.values().iter().map(ToString::to_string).collect();
        println!("{}", cells.join(" · "));
    }
    conn.close().await
}
