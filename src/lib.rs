//! # rustflake-client
//!
//! An unofficial, community-driven async (tokio) Rust client for **YakLake** and, in beta, **Snowflake**.
//!
//! It speaks the HTTP protocol those servers already serve: password or key-pair (RS256 JWT) login over TLS
//! (rustls, certificate verification always on), queries with positional or named binds, Arrow and JSON results with
//! typed values, result chunks, transactions, session keep-alive and logout, and `PUT` uploads to YakLake stages.
//!
//! | Server | Status |
//! |---|---|
//! | YakLake | tested — the features in this crate run in our test suite against a real YakLake server |
//! | Snowflake | **beta** — same protocol, not tested against Snowflake by the maintainers; please report gaps as issues |
//!
//! ```no_run
//! # async fn demo() -> rustflake_client::Result<()> {
//! use rustflake_client::{Config, Connection, params};
//!
//! let conn = Connection::connect(
//!     Config::new("acme-lake.example.com", "acme", "ANALYST")
//!         .password(std::env::var("RUSTFLAKE_PASSWORD").unwrap_or_default())
//!         .database("ANALYTICS")
//!         .schema("PUBLIC"),
//! )
//! .await?;
//! let result = conn.query("SELECT id, name FROM people WHERE id > ?", params![10]).await?;
//! for row in &result.rows {
//!     println!("{} {}", row.get(0).unwrap(), row.get_by_name("NAME").unwrap());
//! }
//! conn.close().await?;
//! # Ok(()) }
//! ```
//!
//! | Module | What |
//! |---|---|
//! | [`config`] | [`Config`] — host, account, user, auth, database/schema/warehouse/role, session parameters, TLS |
//! | [`connection`] | [`Connection`] — connect, query, execute, Arrow batches, transactions, heartbeat, close |
//! | [`params`](mod@params) | [`Param`] / [`Params`] — bind values in the form the server reads |
//! | [`value`] | [`Value`] / [`Decimal`] — typed result values |
//! | [`result`] | [`QueryResult`], [`Row`], [`Column`] |
//! | [`error`] | [`Error`] — server code (6 digits), SQLSTATE, message, query id |
//!
//! "Snowflake" is a trademark of Snowflake Inc. This project is not affiliated with, endorsed by or sponsored by
//! Snowflake Inc.
//!
//! ## 한국어 요약
//!
//! YakLake 와 Snowflake(베타)에 붙는 비공식·커뮤니티 비동기 Rust 클라이언트입니다. 서버가 이미 제공하는 HTTP 프로토콜을
//! 그대로 씁니다 — 비밀번호·키 쌍(RS256 JWT) 로그인(TLS 검증은 늘 켬), 위치·이름 바인드, Arrow·JSON 결과의 타입 있는 값,
//! 결과 조각, 트랜잭션, 하트비트, 닫기, YakLake 스테이지 PUT. YakLake 에서는 이 크레이트의 기능을 실제 서버로 시험했고,
//! Snowflake 는 베타(관리자가 Snowflake 에서 시험하지 않음)입니다 — 부족한 점은 이슈로 알려 주세요. Snowflake 는
//! Snowflake Inc. 의 상표이며 이 프로젝트는 Snowflake Inc. 와 관계가 없습니다.

#![deny(missing_docs)]

mod auth;
pub mod config;
pub mod connection;
mod decode;
pub mod error;
pub mod params;
mod put;
pub mod result;
mod rowtype;
mod transport;
pub mod value;

/// The Arrow crate this client decodes with, re-exported so your `RecordBatch` type is the same one.
pub use arrow;
pub use config::{Auth, Config, Protocol, ResultFormat, Secret, TlsOptions};
pub use connection::{Connection, SessionInfo};
pub use error::{Error, Result, ServerError};
pub use params::{Param, Params};
pub use result::{Column, QueryResult, Row, WireFormat};
pub use value::{Decimal, Value};
