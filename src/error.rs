//! Errors. A server error keeps what the server sent — the 6-digit code, SQLSTATE, message and query id. Failures before
//! the server answers (configuration, TLS, connection, unexpected response shape) are separate variants.
//!
//! 서버 오류는 서버가 보낸 6자리 코드·SQLSTATE·메시지·queryId 를 그대로 담고, 서버에 닿기 전의 실패(설정·TLS·연결·응답
//! 모양)는 따로 나눈다.

use std::fmt;

/// The result type of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error the server returned (response envelope with `success = false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerError {
    /// 6-digit, zero-padded numeric code (for example `"002003"`).
    pub code: String,
    /// 5-character SQLSTATE: the value in the response, or for a few login errors that carry none, the well-known state
    /// of that code (`28000`); otherwise `None`.
    pub sql_state: Option<String>,
    /// The server message, unchanged.
    pub message: String,
    /// The query id, for statement errors.
    pub query_id: Option<String>,
}

impl ServerError {
    /// The code as a number (`"002003"` → 2003); 0 when it is not numeric.
    pub fn number(&self) -> i64 {
        self.code.parse().unwrap_or(0)
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(s) = &self.sql_state {
            write!(f, " ({s})")?;
        }
        write!(f, ": {}", self.message)?;
        if let Some(q) = &self.query_id {
            write!(f, " [queryId {q}]")?;
        }
        Ok(())
    }
}

/// A client error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The server answered with an error (login failure, SQL error, expired session, …).
    Server(ServerError),
    /// The configuration is wrong (no host, unreadable key, …). Nothing was sent to the server.
    Config(String),
    /// TLS setup or certificate verification failed.
    Tls(String),
    /// Connecting or transferring failed (name resolution, TCP, HTTP).
    Transport(String),
    /// A time limit passed (the text says what was being waited for).
    Timeout(&'static str),
    /// An HTTP status other than 200 (for example 403 on a result chunk). Keeps the start of the body.
    Http {
        /// HTTP status code.
        status: u16,
        /// Start of the body (at most 200 characters).
        body: String,
    },
    /// The response does not have a shape this client understands.
    Protocol(String),
    /// The connection was already closed.
    Closed,
    /// A local `PUT` file could not be found or read (only the statement reached the server; nothing was uploaded).
    LocalFile(String),
}

impl Error {
    /// The 6-digit code of a server error.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Server(e) => Some(&e.code),
            _ => None,
        }
    }

    /// The SQLSTATE of a server error.
    pub fn sql_state(&self) -> Option<&str> {
        match self {
            Error::Server(e) => e.sql_state.as_deref(),
            _ => None,
        }
    }

    /// The query id of a statement error.
    pub fn query_id(&self) -> Option<&str> {
        match self {
            Error::Server(e) => e.query_id.as_deref(),
            _ => None,
        }
    }

    /// The server error, if this is one.
    pub fn as_server(&self) -> Option<&ServerError> {
        match self {
            Error::Server(e) => Some(e),
            _ => None,
        }
    }

    pub(crate) fn protocol(what: impl Into<String>) -> Error {
        Error::Protocol(what.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Server(e) => write!(f, "server error {e}"),
            Error::Config(m) => write!(f, "configuration error: {m}"),
            Error::Tls(m) => write!(f, "TLS error: {m}"),
            Error::Transport(m) => write!(f, "transport error: {m}"),
            Error::Timeout(what) => write!(f, "timed out waiting for {what}"),
            Error::Http { status, body } => write!(f, "HTTP {status}: {body}"),
            Error::Protocol(m) => write!(f, "unexpected response: {m}"),
            Error::Closed => write!(f, "the connection is closed"),
            Error::LocalFile(m) => write!(f, "local file error: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ServerError> for Error {
    fn from(e: ServerError) -> Self {
        Error::Server(e)
    }
}

/// 응답에 sqlState 가 없을 때 채우는 값 — 로그인·키 쌍(JWT) 실패 코드만 둔다(모두 인증 실패 `28000`). 그 밖의 코드는
/// 짐작하지 않고 `None` 으로 둔다.
fn known_sql_state(code: &str) -> Option<&'static str> {
    match code {
        "390100" | "390144" | "394301" | "394302" | "394303" | "394304" | "394305" | "394306" => {
            Some("28000")
        }
        _ => None,
    }
}

/// 서버 응답 봉투의 실패를 오류로. `data` 의 sqlState·queryId 를 읽고, sqlState 가 없으면 [`known_sql_state`] 의 짧은 표를 본다.
pub(crate) fn from_envelope(
    code: Option<&str>,
    message: Option<&str>,
    data: &serde_json::Value,
) -> Error {
    let code = code.unwrap_or("000000").to_string();
    let sql_state = data
        .get("sqlState")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| known_sql_state(&code).map(str::to_string));
    let query_id = data
        .get("queryId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Error::Server(ServerError {
        code,
        sql_state,
        message: message.unwrap_or_default().to_string(),
        query_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn query_error_keeps_code_state_message_and_query_id() {
        let e = from_envelope(
            Some("002003"),
            Some("Object 'T' does not exist or not authorized."),
            &json!({"queryId": "3f0c7a52-0b1e-4c63-9d6e-8f1f6d0b2a41", "sqlState": "42S02", "errorCode": "002003"}),
        );
        assert_eq!(e.code(), Some("002003"));
        assert_eq!(e.sql_state(), Some("42S02"));
        assert_eq!(e.query_id(), Some("3f0c7a52-0b1e-4c63-9d6e-8f1f6d0b2a41"));
        assert_eq!(e.as_server().unwrap().number(), 2003);
        let text = e.to_string();
        assert!(text.contains("002003 (42S02)"), "{text}");
    }

    #[test]
    fn login_error_takes_sql_state_from_the_short_table() {
        // 로그인 오류 봉투에는 sqlState 가 없을 수 있다(data = {}) — 짧은 표에서 채운다.
        let e = from_envelope(Some("390100"), Some("Login failed."), &json!({}));
        assert_eq!(e.sql_state(), Some("28000"));
        assert_eq!(e.query_id(), None);
        let unknown = from_envelope(Some("999999"), None, &json!({}));
        assert_eq!(unknown.sql_state(), None);
    }
}
