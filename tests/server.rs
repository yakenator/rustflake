//! Integration tests against a running server. They are `#[ignore]`d so `cargo test` needs no network; run them with
//!
//! ```text
//! RUSTFLAKE_TEST_URL=https://acme-lake.example.com RUSTFLAKE_TEST_ACCOUNT=acme RUSTFLAKE_TEST_USER=TESTER \
//! RUSTFLAKE_TEST_PASSWORD=… cargo test --test server -- --ignored --test-threads 2
//! ```
//!
//! | Variable | Meaning |
//! |---|---|
//! | `RUSTFLAKE_TEST_URL` | `https://host[:port]` or `http://127.0.0.1:port` (required) |
//! | `RUSTFLAKE_TEST_ACCOUNT`, `RUSTFLAKE_TEST_USER` | account and user (required) |
//! | `RUSTFLAKE_TEST_PASSWORD` | password of that user (password tests) |
//! | `RUSTFLAKE_TEST_PRIVATE_KEY_FILE` | private key PEM registered on that user (key-pair tests; optional) |
//! | `RUSTFLAKE_TEST_PRIVATE_KEY_PASSPHRASE` | passphrase, when that key is encrypted PKCS#8 |
//! | `RUSTFLAKE_TEST_DATABASE`, `RUSTFLAKE_TEST_SCHEMA` | where the tests may create and drop tables (required) |
//! | `RUSTFLAKE_TEST_CA_FILE` | an extra CA to trust (PEM) |
//!
//! The tests create tables named `RUSTFLAKE_T_*` and drop them again. They are written for YakLake; against other
//! servers some statements (for example `PUT` to a table stage) may not apply.
//!
//! 실제 서버에 붙는 통합 시험. 기본은 `#[ignore]` 라 네트워크 없이 `cargo test` 가 돈다. 위 환경변수를 주고 `--ignored` 로 켠다.

use std::time::Duration;

use rustflake_client::{
    params, Config, Connection, Decimal, Error, Param, Params, Protocol, ResultFormat, Value,
    WireFormat,
};

const SKIP: &str =
    "needs a running server: set RUSTFLAKE_TEST_URL and friends (see the file header)";

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn need(name: &str) -> String {
    var(name).unwrap_or_else(|| panic!("{name} is not set — {SKIP}"))
}

/// 환경변수의 서버 주소·계정으로 설정을 만든다(인증은 부르는 쪽이 정한다).
fn base() -> Config {
    let url = need("RUSTFLAKE_TEST_URL");
    let (scheme, rest) = url
        .split_once("://")
        .unwrap_or_else(|| panic!("RUSTFLAKE_TEST_URL must start with https:// or http://"));
    let rest = rest.trim_end_matches('/');
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') || h.ends_with(']') => (
            h.to_string(),
            Some(p.parse::<u16>().expect("port is a number")),
        ),
        _ => (rest.to_string(), None),
    };
    let mut c = Config::new(
        host,
        need("RUSTFLAKE_TEST_ACCOUNT"),
        need("RUSTFLAKE_TEST_USER"),
    )
    .database(need("RUSTFLAKE_TEST_DATABASE"))
    .schema(need("RUSTFLAKE_TEST_SCHEMA"))
    .session_parameter("TIMEZONE", "UTC")
    .query_timeout(Duration::from_secs(120));
    if let Some(p) = port {
        c = c.port(p);
    }
    match scheme {
        "https" => {}
        "http" => c = c.protocol(Protocol::Http),
        other => panic!("unknown scheme {other:?} in RUSTFLAKE_TEST_URL"),
    }
    if let Some(path) = var("RUSTFLAKE_TEST_CA_FILE") {
        c = c.add_root_certificate_pem(std::fs::read(path).expect("CA file"));
    }
    c
}

fn with_password() -> Config {
    base().password(need("RUSTFLAKE_TEST_PASSWORD"))
}

async fn connect() -> Connection {
    Connection::connect(with_password())
        .await
        .expect("password login")
}

fn int(v: &Value) -> i64 {
    v.as_i64()
        .unwrap_or_else(|| panic!("not an integer: {v:?}"))
}

/// 시험마다 다른 표 이름(같은 서버에서 시험을 함께 돌려도 겹치지 않게).
fn table(tag: &str) -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("RUSTFLAKE_T_{tag}_{}", n % 1_000_000_000)
}

const TYPES_SQL: &str =
    "SELECT 42 AS I, 15.25::NUMBER(10,2) AS D, 1.5::FLOAT AS F, 'kiwi' AS S, TRUE AS B, \
     '2026-12-02'::DATE AS DT, '01:02:03.5'::TIME AS TM, \
     '2026-12-02 01:02:03.123456789'::TIMESTAMP_NTZ AS NTZ, \
     '2026-12-02 01:02:03 +09:00'::TIMESTAMP_TZ AS TZ, \
     '2026-12-02 01:02:03'::TIMESTAMP_LTZ AS LTZ, \
     TO_BINARY('AB01', 'HEX') AS BIN, PARSE_JSON('{\"a\": [1, 2]}') AS V, NULL AS N";

/// Password login; the same query over Arrow and JSON decodes to the same, expected values.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a running server (RUSTFLAKE_TEST_URL)"]
async fn types_arrive_the_same_over_arrow_and_json() {
    use chrono::{FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc};
    let arrow = Connection::connect(with_password().result_format(ResultFormat::Arrow))
        .await
        .unwrap();
    let json = Connection::connect(with_password().result_format(ResultFormat::Json))
        .await
        .unwrap();
    let a = arrow.query(TYPES_SQL, ()).await.unwrap();
    let j = json.query(TYPES_SQL, ()).await.unwrap();
    assert_eq!(j.format, WireFormat::Json);
    assert_eq!(a.rows.len(), 1);
    assert_eq!(
        a.rows[0].values(),
        j.rows[0].values(),
        "Arrow and JSON decode to the same values"
    );
    let r = &a.rows[0];
    assert_eq!(
        r.get_by_name("I"),
        Some(&Value::Number(Decimal::new(42, 0)))
    );
    assert_eq!(
        r.get_by_name("D"),
        Some(&Value::Number(Decimal::new(1525, 2)))
    );
    assert_eq!(r.get_by_name("F"), Some(&Value::Float(1.5)));
    assert_eq!(r.get_by_name("S"), Some(&Value::Text("kiwi".into())));
    assert_eq!(r.get_by_name("B"), Some(&Value::Boolean(true)));
    assert_eq!(
        r.get_by_name("DT"),
        Some(&Value::Date(NaiveDate::from_ymd_opt(2026, 12, 2).unwrap()))
    );
    assert_eq!(
        r.get_by_name("TM"),
        Some(&Value::Time(
            NaiveTime::from_hms_milli_opt(1, 2, 3, 500).unwrap()
        ))
    );
    let ntz = NaiveDate::from_ymd_opt(2026, 12, 2)
        .unwrap()
        .and_hms_nano_opt(1, 2, 3, 123_456_789)
        .unwrap();
    assert_eq!(r.get_by_name("NTZ"), Some(&Value::TimestampNtz(ntz)));
    match r.get_by_name("TZ") {
        Some(Value::TimestampTz(t)) => {
            let want = FixedOffset::east_opt(9 * 3600)
                .unwrap()
                .with_ymd_and_hms(2026, 12, 2, 1, 2, 3)
                .unwrap();
            assert_eq!(*t, want);
            assert_eq!(
                t.offset().local_minus_utc(),
                9 * 3600,
                "the value's own offset is kept"
            );
        }
        other => panic!("TZ: {other:?}"),
    }
    assert_eq!(
        r.get_by_name("LTZ"),
        Some(&Value::TimestampLtz(
            Utc.with_ymd_and_hms(2026, 12, 2, 1, 2, 3).unwrap()
        )),
        "session TIMEZONE is UTC"
    );
    assert_eq!(r.get_by_name("BIN"), Some(&Value::Binary(vec![0xAB, 0x01])));
    assert_eq!(
        r.get_by_name("V"),
        Some(&Value::Variant(serde_json::json!({"a": [1, 2]})))
    );
    assert_eq!(r.get_by_name("N"), Some(&Value::Null));
    if a.format == WireFormat::Arrow {
        assert!(!a.batches.is_empty());
    }
    assert!(matches!(
        json.query_arrow("SELECT 1", ()).await,
        Err(Error::Protocol(_))
    ));
    arrow.close().await.unwrap();
    json.close().await.unwrap();
}

/// A result large enough to come in chunks arrives complete and in order, over both formats.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a running server (RUSTFLAKE_TEST_URL)"]
async fn large_results_come_in_chunks() {
    const N: i64 = 60_000;
    for format in [ResultFormat::Arrow, ResultFormat::Json] {
        let c = Connection::connect(with_password().result_format(format))
            .await
            .unwrap();
        let r = c
            .query(
                &format!("SELECT SEQ4() AS N, 'n' || SEQ4() AS NAME FROM TABLE(GENERATOR(ROWCOUNT => {N})) ORDER BY N"),
                (),
            )
            .await
            .unwrap();
        assert_eq!(r.rows.len() as i64, N, "{format:?}");
        for (i, row) in r.rows.iter().enumerate() {
            assert_eq!(int(row.get(0).unwrap()), i as i64, "{format:?} row {i}");
        }
        assert_eq!(
            r.rows
                .last()
                .unwrap()
                .get_by_name("NAME")
                .and_then(Value::as_str),
            Some(format!("n{}", N - 1).as_str())
        );
        c.close().await.unwrap();
    }
}

/// Positional and named binds of every kind; a rolled-back transaction leaves nothing behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a running server (RUSTFLAKE_TEST_URL)"]
async fn binds_and_transactions() {
    use chrono::{NaiveDate, TimeZone, Utc};
    let c = connect().await;
    let t = table("BIND");
    c.execute(
        &format!(
            "CREATE OR REPLACE TABLE {t} (ID INT, AMOUNT NUMBER(10,2), RATIO FLOAT, NAME STRING, OK BOOLEAN, \
             D DATE, TS TIMESTAMP_NTZ, RAW BINARY, NOTE STRING)"
        ),
        (),
    )
    .await
    .unwrap();
    let day = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
    let ts = Utc
        .with_ymd_and_hms(2026, 12, 3, 4, 5, 6)
        .unwrap()
        .naive_utc();
    let n = c
        .execute(
            &format!("INSERT INTO {t} VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            params![
                1,
                Decimal::new(1999, 2),
                0.25,
                "kiwi",
                true,
                day,
                ts,
                vec![0xABu8, 0x01],
                None::<String>
            ],
        )
        .await
        .unwrap();
    assert_eq!(n, 1);
    let r = c
        .query(
            &format!("SELECT ID, AMOUNT, NAME, D, TS, RAW, NOTE FROM {t} WHERE NAME = :name AND AMOUNT > :min"),
            Params::named([("name", Param::from("kiwi")), (":min", Param::from(Decimal::new(10, 0)))]),
        )
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    let row = &r.rows[0];
    assert_eq!(int(row.get(0).unwrap()), 1);
    assert_eq!(row.get(1), Some(&Value::Number(Decimal::new(1999, 2))));
    assert_eq!(row.get(3), Some(&Value::Date(day)));
    assert_eq!(row.get(4), Some(&Value::TimestampNtz(ts)));
    assert_eq!(row.get(5), Some(&Value::Binary(vec![0xAB, 0x01])));
    assert_eq!(row.get(6), Some(&Value::Null));
    c.begin().await.unwrap();
    c.execute(&format!("INSERT INTO {t} (ID) VALUES (?)"), params![2])
        .await
        .unwrap();
    c.rollback().await.unwrap();
    c.begin().await.unwrap();
    c.execute(&format!("INSERT INTO {t} (ID) VALUES (?)"), params![3])
        .await
        .unwrap();
    c.commit().await.unwrap();
    let ids = c
        .query(&format!("SELECT ID FROM {t} ORDER BY ID"), ())
        .await
        .unwrap();
    let ids: Vec<i64> = ids.rows.iter().map(|r| int(r.get(0).unwrap())).collect();
    assert_eq!(ids, vec![1, 3], "the rolled-back row is gone");
    c.execute(&format!("DROP TABLE {t}"), ()).await.unwrap();
    c.close().await.unwrap();
}

/// A SQL error carries the code, SQLSTATE, message and query id; a wrong password is refused; a closed connection stays
/// closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a running server (RUSTFLAKE_TEST_URL)"]
async fn errors_and_close() {
    let c = connect().await;
    let e = c
        .query("SELECT * FROM RUSTFLAKE_NO_SUCH_TABLE", ())
        .await
        .unwrap_err();
    let s = e
        .as_server()
        .unwrap_or_else(|| panic!("server error expected: {e}"));
    assert_eq!(s.code.len(), 6, "{e}");
    assert!(s.sql_state.is_some(), "{e}");
    assert!(s.query_id.is_some(), "{e}");
    let bad = Connection::connect(base().password("rustflake-wrong-password-1"))
        .await
        .unwrap_err();
    assert!(bad.code().is_some_and(|c| c.starts_with("39")), "{bad}");
    c.heartbeat().await.unwrap();
    assert!(c.session_info().database.is_some());
    c.close().await.unwrap();
    assert!(matches!(c.query("SELECT 1", ()).await, Err(Error::Closed)));
    c.close().await.unwrap();
}

/// Key-pair login (RS256 JWT) with the registered key — unencrypted or encrypted PKCS#8 — and refusal of a key that is
/// not registered (the throwaway key in tests/fixtures).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a running server (RUSTFLAKE_TEST_URL) and RUSTFLAKE_TEST_PRIVATE_KEY_FILE"]
async fn key_pair_login_and_wrong_key() {
    let pem =
        std::fs::read_to_string(need("RUSTFLAKE_TEST_PRIVATE_KEY_FILE")).expect("private key file");
    let mut cfg = base().private_key_pem(pem.clone());
    if let Some(p) = var("RUSTFLAKE_TEST_PRIVATE_KEY_PASSPHRASE") {
        cfg = cfg.private_key_passphrase(p);
    }
    let c = Connection::connect(cfg).await.expect("key-pair login");
    let r = c.query("SELECT CURRENT_USER()", ()).await.unwrap();
    assert!(
        r.scalar()
            .and_then(Value::as_str)
            .is_some_and(|u| u.eq_ignore_ascii_case(&need("RUSTFLAKE_TEST_USER"))),
        "{:?}",
        r.scalar()
    );
    c.close().await.unwrap();
    // 등록되지 않은 키(시험 고정 자료의 버림 키)는 서버가 거절한다.
    let throwaway = format!(
        "-----BEGIN {l}-----\n{}\n-----END {l}-----\n",
        include_str!("fixtures/rsa_pkcs8.b64").trim(),
        l = concat!("PRIVATE", " KEY")
    );
    assert_ne!(
        pem.trim(),
        throwaway.trim(),
        "register a key other than the fixture key"
    );
    let e = Connection::connect(base().private_key_pem(throwaway))
        .await
        .unwrap_err();
    assert!(e.code().is_some_and(|c| c.starts_with("39")), "{e}");
    assert_eq!(e.sql_state(), Some("28000"), "{e}");
}

/// PUT uploads a local file to a table stage (gzip on the way) and COPY INTO loads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a running YakLake server (RUSTFLAKE_TEST_URL)"]
async fn put_then_copy_into() {
    let c = connect().await;
    let t = table("PUT");
    c.execute(
        &format!("CREATE OR REPLACE TABLE {t} (K INT, V STRING)"),
        (),
    )
    .await
    .unwrap();
    let dir = std::env::temp_dir().join(format!("rustflake-put-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("rows 1.csv");
    std::fs::write(&file, "1,one\n2,two\n3,three\n").unwrap();
    let local = file.display().to_string().replace('\'', "''");
    let put = c
        .query(&format!("PUT 'file://{local}' @%{t}"), ())
        .await
        .unwrap();
    assert_eq!(put.rows.len(), 1);
    let row = &put.rows[0];
    assert_eq!(row.get(0).and_then(Value::as_str), Some("rows 1.csv"));
    assert_eq!(row.get(1).and_then(Value::as_str), Some("rows 1.csv.gz"));
    assert_eq!(row.get(6).and_then(Value::as_str), Some("UPLOADED"));
    // 같은 파일을 다시 올리면(OVERWRITE = FALSE) 건너뛴다.
    let again = c
        .query(&format!("PUT 'file://{local}' @%{t}"), ())
        .await
        .unwrap();
    assert_eq!(
        again.rows[0].get(6).and_then(Value::as_str),
        Some("SKIPPED")
    );
    c.query(
        &format!("COPY INTO {t} FROM @%{t} FILE_FORMAT = (TYPE = CSV)"),
        (),
    )
    .await
    .unwrap();
    let r = c
        .query(&format!("SELECT K, V FROM {t} ORDER BY K"), ())
        .await
        .unwrap();
    let got: Vec<(i64, String)> = r
        .rows
        .iter()
        .map(|row| {
            (
                int(row.get(0).unwrap()),
                row.get(1).and_then(Value::as_str).unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![(1, "one".into()), (2, "two".into()), (3, "three".into())]
    );
    // 없는 로컬 파일은 아무것도 올리지 않고 LocalFile 오류.
    let missing = dir.join("nope.csv").display().to_string();
    assert!(matches!(
        c.query(&format!("PUT 'file://{missing}' @%{t}"), ()).await,
        Err(Error::LocalFile(_))
    ));
    c.execute(&format!("DROP TABLE {t}"), ()).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    c.close().await.unwrap();
}
