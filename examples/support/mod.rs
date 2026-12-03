//! Shared by the examples: builds the connection settings from environment variables. Passwords and keys come only
//! from the environment — never from arguments, never printed.
//!
//! | Variable | Meaning |
//! |---|---|
//! | `RUSTFLAKE_HOST` | server name (required) |
//! | `RUSTFLAKE_PORT` | port (default 443) |
//! | `RUSTFLAKE_ACCOUNT` | account (default: the host's first label, without a trailing `-lake`) |
//! | `RUSTFLAKE_USER` | user (required) |
//! | `RUSTFLAKE_PASSWORD` | password (or the key below) |
//! | `RUSTFLAKE_PRIVATE_KEY_FILE` | RSA private key PEM file (key-pair login) |
//! | `RUSTFLAKE_PRIVATE_KEY_PASSPHRASE` | passphrase of an encrypted PKCS#8 key |
//! | `RUSTFLAKE_DATABASE`, `RUSTFLAKE_SCHEMA`, `RUSTFLAKE_WAREHOUSE`, `RUSTFLAKE_ROLE` | initial names |
//! | `RUSTFLAKE_CA_FILE` | an extra CA to trust (PEM) |
//! | `RUSTFLAKE_INSECURE_HTTP=1` | plain HTTP (loopback tests only) |
//!
//! 예시 공용: 환경변수로 연결 설정을 만든다(비밀번호·키는 환경변수로만 — 인자·로그에 찍지 않는다).

use rustflake_client::{Config, Protocol};

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn config_from_env() -> Config {
    let host = var("RUSTFLAKE_HOST").expect("RUSTFLAKE_HOST is required");
    let user = var("RUSTFLAKE_USER").expect("RUSTFLAKE_USER is required");
    let account = var("RUSTFLAKE_ACCOUNT").unwrap_or_else(|| {
        let first = host.split('.').next().unwrap_or_default();
        first.strip_suffix("-lake").unwrap_or(first).to_string()
    });
    let mut c = Config::new(host, account, user);
    if let Some(p) = var("RUSTFLAKE_PORT") {
        c = c.port(p.parse().expect("RUSTFLAKE_PORT is a number"));
    }
    if var("RUSTFLAKE_INSECURE_HTTP").as_deref() == Some("1") {
        c = c.protocol(Protocol::Http);
    }
    if let Some(path) = var("RUSTFLAKE_PRIVATE_KEY_FILE") {
        c = c.private_key_pem(std::fs::read_to_string(path).expect("private key file"));
        if let Some(pass) = var("RUSTFLAKE_PRIVATE_KEY_PASSPHRASE") {
            c = c.private_key_passphrase(pass);
        }
    } else {
        c = c.password(var("RUSTFLAKE_PASSWORD").unwrap_or_default());
    }
    if let Some(v) = var("RUSTFLAKE_DATABASE") {
        c = c.database(v);
    }
    if let Some(v) = var("RUSTFLAKE_SCHEMA") {
        c = c.schema(v);
    }
    if let Some(v) = var("RUSTFLAKE_WAREHOUSE") {
        c = c.warehouse(v);
    }
    if let Some(v) = var("RUSTFLAKE_ROLE") {
        c = c.role(v);
    }
    if let Some(path) = var("RUSTFLAKE_CA_FILE") {
        c = c.add_root_certificate_pem(std::fs::read(path).expect("CA file"));
    }
    c
}
