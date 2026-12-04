# rustflake

[![crates.io](https://img.shields.io/crates/v/rustflake-client.svg)](https://crates.io/crates/rustflake-client)
[![docs.rs](https://docs.rs/rustflake-client/badge.svg)](https://docs.rs/rustflake-client)
[![CI](https://github.com/yakenator/rustflake/actions/workflows/ci.yml/badge.svg)](https://github.com/yakenator/rustflake/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**An async Rust client for YakLake and Snowflake (beta). Unofficial and community-driven.**

> Tested end to end on YakLake · Snowflake support (beta) — if something is missing or breaks, please
> [open an issue](https://github.com/yakenator/rustflake/issues/new/choose).

[English](#english) · [한국어](#한국어)

---

## English

`rustflake-client` is an async (tokio) Rust client for the HTTP protocol that YakLake serves, which is the same
protocol Snowflake serves. No ODBC driver, no JVM and no client library to install — just a Cargo dependency.

- Password and key-pair login (RS256 JWT from an RSA key: PKCS#8, encrypted PKCS#8, PKCS#1)
- TLS with rustls; certificate verification is always on
- Positional (`?`, `:1`) and named (`:name`) binds
- JSON and Arrow results decoded to typed values (exact decimals, dates, times, timestamps with offsets, binary, JSON)
- Large results in chunks, downloaded in parallel and kept in order
- Transactions, automatic session-token renewal, optional heartbeat, clean logout
- `PUT` of local files to YakLake stages (with automatic gzip), ready for `COPY INTO`

### Install

```toml
[dependencies]
rustflake-client = "0.2"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Minimum supported Rust version: **1.89**.

### Quick start

```rust
use rustflake_client::{Config, Connection, params};

#[tokio::main]
async fn main() -> rustflake_client::Result<()> {
    let conn = Connection::connect(
        Config::new("acme-lake.yakcloud.io", "acme", "ANALYST")
            .password(std::env::var("RUSTFLAKE_PASSWORD").unwrap_or_default())
            .database("ANALYTICS")
            .schema("PUBLIC"),
    )
    .await?;

    let result = conn
        .query("SELECT ID, NAME FROM PEOPLE WHERE ID > ?", params![10])
        .await?;
    for row in &result.rows {
        println!("{} {}", row.get(0).unwrap(), row.get_by_name("NAME").unwrap());
    }
    conn.close().await
}
```

For Snowflake, the host is your account host, for example
`Config::new("myorg-myaccount.snowflakecomputing.com", "myorg-myaccount", "ANALYST")`.

### Authentication

| Method | How |
|---|---|
| Password | `.password(secret)` |
| Key pair, PKCS#8 (`BEGIN PRIVATE KEY`) | `.private_key_pem(pem_text)` |
| Key pair, encrypted PKCS#8 (`BEGIN ENCRYPTED PRIVATE KEY`) | `.private_key_pem(pem_text).private_key_passphrase(passphrase)` — PBES2 with PBKDF2 or scrypt and AES-CBC |
| Key pair, PKCS#1 (`BEGIN RSA PRIVATE KEY`) | `.private_key_pem(pem_text)` — unencrypted only |

For key-pair login, register the public key on the user first, for example
`ALTER USER ANALYST SET RSA_PUBLIC_KEY = '<base64 body of the public key>'` (a second key slot,
`RSA_PUBLIC_KEY_2`, lets you rotate keys without downtime). Make a key with OpenSSL:

```sh
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 | \
  openssl pkcs8 -topk8 -v2 aes-256-cbc -out rsa_key.p8      # encrypted PKCS#8
openssl pkey -in rsa_key.p8 -pubout -out rsa_key.pub        # public key to register
```

Passwords, keys and passphrases are wrapped in `Secret` and never printed by `Debug`. Keep them out of command-line
arguments and logs; read them from the environment or a secrets store.

### What works where

| Feature | YakLake | Snowflake (beta) |
|---|---|---|
| Password login | ✅ tested | 🧪 beta |
| Key-pair login (PKCS#8, encrypted PKCS#8, PKCS#1) | ✅ tested | 🧪 beta |
| Queries, positional and named binds | ✅ tested | 🧪 beta |
| JSON results, typed values | ✅ tested | 🧪 beta |
| Arrow results | ✅ tested (default) | 🧪 beta — the client sends no result-format preference and reads whatever format the server chooses |
| Result chunks (parallel download, kept in order) | ✅ tested | 🧪 beta |
| gzip-compressed result chunks | unit-tested (YakLake does not compress chunks) | 🧪 beta |
| Transactions, session-token renewal, heartbeat, logout | ✅ tested | 🧪 beta |
| `PUT` to a stage | ✅ tested | ❌ not supported — stages that need client-side encryption are refused before anything is uploaded |
| `GET` from a stage | ❌ not yet | ❌ not yet |
| Asynchronous queries, multi-statement requests, OAuth / SSO / MFA | ❌ not yet | ❌ not yet |

"Tested" means the feature runs in our test suite against a real YakLake server. "Beta" means the client speaks the
same protocol but the maintainers have not tested it against Snowflake — reports from Snowflake users are what move a
row from beta to tested.

### Data types

Every row decodes to the same `Value`s whether the result came as JSON or as Arrow.

| Server type | `Value` | Column information | YakLake | Snowflake (beta) |
|---|---|---|---|---|
| NUMBER | `Number(Decimal)` — exact, up to 38 digits | `precision`, `scale` | ✅ tested | 🧪 beta |
| FLOAT | `Float(f64)` | | ✅ tested | 🧪 beta |
| VARCHAR | `Text` | `length` | ✅ tested | 🧪 beta |
| BOOLEAN | `Boolean` | | ✅ tested | 🧪 beta |
| DATE, TIME, TIMESTAMP_NTZ / _LTZ / _TZ | `Date`, `Time`, `TimestampNtz`, `TimestampLtz` (UTC), `TimestampTz` (own offset) | `scale` | ✅ tested | 🧪 beta |
| BINARY | `Binary` | `length` | ✅ tested | 🧪 beta |
| VARIANT, OBJECT, ARRAY, MAP | `Variant(serde_json::Value)` | | ✅ tested | 🧪 beta |
| VECTOR(INT, n), VECTOR(FLOAT, n) | `Variant` — a JSON array of n integers or floats; the length and element type are checked | `vector_dimension`, `vector_element` | ✅ tested (0.2) | 🧪 beta |
| DECFLOAT | `Text` — exact decimal text (`0.3`, `1E+200`) | `precision` 38 | ✅ tested (0.2) | 🧪 beta |
| UUID | `Text` (lower case) | `length` 36 | ✅ tested (0.2) | 🧪 beta |
| IPADDRESS | `Text` | `length` 39 | ✅ tested (0.2) | 🧪 beta |
| GEOGRAPHY, GEOMETRY | GeoJSON → `Variant`, WKT / EWKT → `Text`, WKB / EWKB → `Binary` (by the session's output format) | `ext_type_name` `GEOGRAPHY` / `GEOMETRY` | ✅ tested (0.2) | 🧪 beta |

`Column` and `Value` are `#[non_exhaustive]` since 0.2, so later releases can describe new types without breaking
your code.

### Result formats

By default the client asks a YakLake server for Arrow: queries arrive as Arrow (also available raw through
`Connection::query_arrow`, with the server's field metadata) while DML, DDL and `SHOW` stay JSON. Choose
`ResultFormat::Json` to always get JSON. For hosts ending in `.snowflakecomputing.com` the default is
`ResultFormat::ServerDefault`, which sends no YakLake-specific parameter. Either way, rows decode to the same `Value`s.

### Examples

`examples/` has `connect`, `query`, `binds`, `arrow`, `pool` and `put_copy`. They read their settings from environment
variables (`RUSTFLAKE_HOST`, `RUSTFLAKE_USER`, `RUSTFLAKE_PASSWORD` or `RUSTFLAKE_PRIVATE_KEY_FILE` and
`RUSTFLAKE_PRIVATE_KEY_PASSPHRASE`, `RUSTFLAKE_DATABASE`, `RUSTFLAKE_SCHEMA`, …; see `examples/support/mod.rs`):

```sh
RUSTFLAKE_HOST=acme-lake.yakcloud.io RUSTFLAKE_USER=ANALYST RUSTFLAKE_PASSWORD=… \
  cargo run --example query -- "SELECT CURRENT_VERSION()"
```

### Tests

`cargo test` runs the unit tests without a network. The integration tests in `tests/server.rs` are ignored by default;
point them at a server with `RUSTFLAKE_TEST_URL` and friends (see the file header) and run
`cargo test --test server -- --ignored`.

### Issues and contributions

- Something does not work with Snowflake? Use the **Snowflake compatibility** issue form: client version, auth method,
  the exact error (code, SQLSTATE, message) and a small SQL that reproduces it. **Never paste passwords, tokens,
  private keys or session ids.**
- Bugs and ideas are welcome too — see [CONTRIBUTING.md](CONTRIBUTING.md).
- Security problems: please do not open a public issue; see [SECURITY.md](SECURITY.md).

### Trademarks

"Snowflake" is a trademark of Snowflake Inc. This project is not affiliated with, endorsed by or sponsored by
Snowflake Inc.

### License

Apache License 2.0 — see [LICENSE](LICENSE) and [NOTICE](NOTICE).

---

## 한국어

**YakLake 와 Snowflake(베타)에 붙는 비동기 Rust 클라이언트입니다. 비공식·커뮤니티 프로젝트입니다.**

> YakLake 에서 전체 시험 · Snowflake 지원(베타) — 부족한 점이나 안 되는 점은
> [이슈](https://github.com/yakenator/rustflake/issues/new/choose)로 알려 주세요.

`rustflake-client` 는 YakLake 가 제공하는 HTTP 프로토콜(Snowflake 가 제공하는 것과 같은 프로토콜)을 쓰는 Rust
비동기(tokio) 클라이언트입니다. ODBC 드라이버·JVM·따로 깔 클라이언트 라이브러리 없이 Cargo 의존성 하나면 됩니다.

- 비밀번호 로그인, 키 쌍 로그인(RSA 키로 RS256 JWT — PKCS#8, 암호 걸린 PKCS#8, PKCS#1)
- rustls TLS, 인증서 검증은 늘 켜져 있습니다
- 위치(`?`, `:1`)·이름(`:name`) 바인드
- JSON·Arrow 결과를 타입 있는 값으로(정확한 10진수, 날짜·시각, 오프셋 있는 타임스탬프, 이진, JSON)
- 큰 결과는 조각으로 — 동시에 내려받고 순서는 지킵니다
- 트랜잭션, 세션 토큰 자동 갱신, 하트비트(선택), 닫기
- 로컬 파일을 YakLake 스테이지로 `PUT`(자동 gzip) — 이어서 `COPY INTO`

### 설치

```toml
[dependencies]
rustflake-client = "0.2"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

최소 Rust 판: **1.89**.

### 빠른 시작

위 English 절의 예시와 같습니다. 비밀번호는 코드나 명령 인자에 쓰지 말고 환경변수로 주세요. Snowflake 는 계정 호스트를
그대로 씁니다(예: `myorg-myaccount.snowflakecomputing.com`).

### 인증 방식

| 방식 | 쓰는 법 |
|---|---|
| 비밀번호 | `.password(비밀번호)` |
| 키 쌍, PKCS#8(`BEGIN PRIVATE KEY`) | `.private_key_pem(PEM 글)` |
| 키 쌍, 암호 걸린 PKCS#8(`BEGIN ENCRYPTED PRIVATE KEY`) | `.private_key_pem(PEM 글).private_key_passphrase(암호)` — PBES2(PBKDF2 또는 scrypt + AES-CBC) |
| 키 쌍, PKCS#1(`BEGIN RSA PRIVATE KEY`) | `.private_key_pem(PEM 글)` — 암호 없는 것만 |

키 쌍 로그인은 먼저 사용자에 공개 키를 등록합니다(예: `ALTER USER ANALYST SET RSA_PUBLIC_KEY = '<공개 키 본문>'`,
두 번째 칸 `RSA_PUBLIC_KEY_2` 로 끊김 없이 키를 바꿀 수 있습니다). 비밀번호·키·암호는 `Secret` 으로 감싸 `Debug` 에
찍히지 않습니다.

### 어디서 무엇이 되나

| 기능 | YakLake | Snowflake(베타) |
|---|---|---|
| 비밀번호 로그인 | ✅ 시험함 | 🧪 베타 |
| 키 쌍 로그인(PKCS#8·암호 걸린 PKCS#8·PKCS#1) | ✅ 시험함 | 🧪 베타 |
| 질의, 위치·이름 바인드 | ✅ 시험함 | 🧪 베타 |
| JSON 결과, 타입 있는 값 | ✅ 시험함 | 🧪 베타 |
| Arrow 결과 | ✅ 시험함(기본) | 🧪 베타 — 결과 형식 선호를 보내지 않고 서버가 고른 형식을 읽습니다 |
| 결과 조각(동시 내려받기, 순서 유지) | ✅ 시험함 | 🧪 베타 |
| gzip 으로 압축된 결과 조각 | 단위 시험만(YakLake 는 조각을 압축하지 않음) | 🧪 베타 |
| 트랜잭션, 세션 토큰 갱신, 하트비트, 닫기 | ✅ 시험함 | 🧪 베타 |
| 스테이지 `PUT` | ✅ 시험함 | ❌ 지원 안 함 — 클라이언트 쪽 암호화가 필요한 스테이지는 올리기 전에 멈춥니다 |
| 스테이지 `GET` | ❌ 아직 | ❌ 아직 |
| 비동기 질의, 다중 문장, OAuth·SSO·MFA | ❌ 아직 | ❌ 아직 |

"시험함" 은 실제 YakLake 서버로 시험을 돌린 기능, "베타" 는 같은 프로토콜로 동작하지만 관리자가 Snowflake 에서 시험하지
않은 기능입니다. Snowflake 사용자의 이슈가 베타를 "시험함" 으로 옮깁니다.

### 자료형

결과가 JSON 으로 오든 Arrow 로 오든 같은 `Value` 로 읽힙니다.

| 서버 형 | `Value` | 열 정보 | YakLake | Snowflake(베타) |
|---|---|---|---|---|
| NUMBER | `Number(Decimal)` — 정확한 값, 38자리까지 | `precision`, `scale` | ✅ 시험함 | 🧪 베타 |
| FLOAT | `Float(f64)` | | ✅ 시험함 | 🧪 베타 |
| VARCHAR | `Text` | `length` | ✅ 시험함 | 🧪 베타 |
| BOOLEAN | `Boolean` | | ✅ 시험함 | 🧪 베타 |
| DATE, TIME, TIMESTAMP_NTZ·_LTZ·_TZ | `Date`, `Time`, `TimestampNtz`, `TimestampLtz`(UTC), `TimestampTz`(값의 오프셋) | `scale` | ✅ 시험함 | 🧪 베타 |
| BINARY | `Binary` | `length` | ✅ 시험함 | 🧪 베타 |
| VARIANT, OBJECT, ARRAY, MAP | `Variant(serde_json::Value)` | | ✅ 시험함 | 🧪 베타 |
| VECTOR(INT, n), VECTOR(FLOAT, n) | `Variant` — 정수 또는 실수 n개의 JSON 배열, 길이·원소 형을 검사합니다 | `vector_dimension`, `vector_element` | ✅ 시험함(0.2) | 🧪 베타 |
| DECFLOAT | `Text` — 정확한 10진 글(`0.3`, `1E+200`) | `precision` 38 | ✅ 시험함(0.2) | 🧪 베타 |
| UUID | `Text`(소문자) | `length` 36 | ✅ 시험함(0.2) | 🧪 베타 |
| IPADDRESS | `Text` | `length` 39 | ✅ 시험함(0.2) | 🧪 베타 |
| GEOGRAPHY, GEOMETRY | GeoJSON → `Variant`, WKT·EWKT → `Text`, WKB·EWKB → `Binary`(세션의 출력 형식대로) | `ext_type_name` `GEOGRAPHY`·`GEOMETRY` | ✅ 시험함(0.2) | 🧪 베타 |

0.2 부터 `Column`·`Value` 는 `#[non_exhaustive]` 입니다 — 다음 판에서 새 형을 더해도 여러분의 코드가 깨지지 않게.

### 이슈·기여

- Snowflake 에서 안 되면 **Snowflake compatibility** 이슈 양식에 클라이언트 판, 인증 방식, 원래 오류(코드·SQLSTATE·메시지),
  재현 SQL 을 적어 주세요. **비밀번호·토큰·개인 키·세션 id 는 절대 붙이지 마세요.**
- 버그·제안도 환영합니다 — [CONTRIBUTING.md](CONTRIBUTING.md).
- 보안 문제는 공개 이슈 대신 [SECURITY.md](SECURITY.md) 의 주소로 알려 주세요.

### 상표

Snowflake 는 Snowflake Inc. 의 상표이며 이 프로젝트는 Snowflake Inc. 와 관계가 없습니다.

### 라이선스

Apache License 2.0 — [LICENSE](LICENSE), [NOTICE](NOTICE).
