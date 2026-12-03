//! Connection settings: [`Config::new`] plus builder methods.
//!
//! ```no_run
//! use rustflake_client::Config;
//! let config = Config::new("acme-lake.example.com", "acme", "ADMIN")
//!     .password(std::env::var("RUSTFLAKE_PASSWORD").unwrap())
//!     .database("ANALYTICS")
//!     .schema("PUBLIC");
//! ```
//!
//! 연결 설정. 만들기는 [`Config::new`] + 빌더 메서드다.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

/// A secret value (password, private key, passphrase). `Debug` never prints it.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// The wrapped value (used only to build request bodies).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl<T: Into<String>> From<T> for Secret {
    fn from(v: T) -> Self {
        Secret::new(v)
    }
}

/// How to log in.
#[derive(Debug, Clone)]
pub enum Auth {
    /// Password.
    Password(Secret),
    /// Key pair: the client signs an RS256 JWT with an RSA private key. Register the public key (SPKI) on the user first.
    KeyPair {
        /// PEM text: `BEGIN PRIVATE KEY` (PKCS#8), `BEGIN ENCRYPTED PRIVATE KEY` (encrypted PKCS#8, PBES2 with AES-CBC)
        /// or `BEGIN RSA PRIVATE KEY` (PKCS#1, unencrypted).
        private_key_pem: Secret,
        /// Passphrase of an encrypted PKCS#8 key (ignored for an unencrypted key).
        passphrase: Option<Secret>,
        /// JWT lifetime (capped at one hour; default 60 seconds).
        lifetime: Duration,
    },
}

/// URL scheme. HTTPS by default; choose HTTP only explicitly (loopback tests, a private front end).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Protocol {
    /// TLS (rustls). Certificate verification is always on — there is no option to turn it off.
    #[default]
    Https,
    /// Plain HTTP.
    Http,
}

/// Preferred result format. The server picks the actual format of each statement (`queryResultFormat`) and the
/// client reads whichever arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResultFormat {
    /// Ask for Arrow (default for YakLake): the login sends the session parameter
    /// `YAKLAKE_RUST_QUERY_RESULT_FORMAT = ARROW`. Queries (SELECT and the like) arrive as Arrow; DML, DDL and SHOW stay JSON.
    #[default]
    Arrow,
    /// Always JSON: the same parameter with `JSON`.
    Json,
    /// Send no result-format parameter and take the server's default. [`Config::new`] picks this for hosts ending in
    /// `.snowflakecomputing.com`, because that parameter is YakLake's own.
    ServerDefault,
}

/// TLS options.
#[derive(Debug, Clone)]
pub struct TlsOptions {
    /// Trust the operating system's root certificates (default true).
    pub native_roots: bool,
    /// Extra CAs to trust (PEM), for servers whose certificate is not from a public CA (local or test servers).
    pub extra_ca_pem: Vec<Vec<u8>>,
}

impl Default for TlsOptions {
    fn default() -> Self {
        TlsOptions {
            native_roots: true,
            extra_ca_pem: Vec::new(),
        }
    }
}

/// Connection settings.
#[derive(Debug, Clone)]
pub struct Config {
    /// Server name (for example `acme-lake.yakcloud.io`). Used for the TLS name check and the `Host` header.
    pub host: String,
    /// Port (default 443 for HTTPS, 80 for HTTP).
    pub port: Option<u16>,
    /// Scheme.
    pub protocol: Protocol,
    /// Account name (sent at login and used in the key-pair JWT).
    pub account: String,
    /// User name.
    pub user: String,
    /// Authentication.
    pub auth: Auth,
    /// Initial database.
    pub database: Option<String>,
    /// Initial schema.
    pub schema: Option<String>,
    /// Initial warehouse.
    pub warehouse: Option<String>,
    /// Initial role.
    pub role: Option<String>,
    /// Session parameters to set at login (for example `TIMEZONE`, `QUERY_TAG`).
    pub session_parameters: BTreeMap<String, serde_json::Value>,
    /// TLS options.
    pub tls: TlsOptions,
    /// Connect to this IP instead of resolving the host (port, TLS name and `Host` stay the same — like
    /// `curl --resolve`). For tests and relays.
    pub resolve_to: Option<IpAddr>,
    /// Preferred result format.
    pub result_format: ResultFormat,
    /// Time limit for the whole login.
    pub login_timeout: Duration,
    /// Time limit for one HTTP request (must be longer than the server's long poll).
    pub request_timeout: Duration,
    /// Time limit for a whole statement (none = wait until it ends).
    pub query_timeout: Option<Duration>,
    /// Keep the session alive with a heartbeat at this interval (none = no heartbeat).
    pub keep_alive: Option<Duration>,
    /// How many result chunks to download at the same time (at least 1).
    pub chunk_prefetch: usize,
    /// Application name sent at login (shows up in the server's access records).
    pub application: Option<String>,
}

/// Snowflake 호스트인가(이름 끝으로만 가린다 — 그 서버에는 YakLake 전용 결과 형식 파라미터를 보내지 않는다).
fn is_snowflake_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    h.ends_with(".snowflakecomputing.com")
}

impl Config {
    /// Settings with the required values. Choose the authentication next with [`Config::password`] or
    /// [`Config::private_key_pem`] (without either, the password is empty).
    pub fn new(
        host: impl Into<String>,
        account: impl Into<String>,
        user: impl Into<String>,
    ) -> Self {
        let host = host.into();
        let result_format = if is_snowflake_host(&host) {
            ResultFormat::ServerDefault
        } else {
            ResultFormat::Arrow
        };
        Config {
            host,
            port: None,
            protocol: Protocol::Https,
            account: account.into(),
            user: user.into(),
            auth: Auth::Password(Secret::new("")),
            database: None,
            schema: None,
            warehouse: None,
            role: None,
            session_parameters: BTreeMap::new(),
            tls: TlsOptions::default(),
            resolve_to: None,
            result_format,
            login_timeout: Duration::from_secs(60),
            request_timeout: Duration::from_secs(300),
            query_timeout: None,
            keep_alive: None,
            chunk_prefetch: 4,
            application: None,
        }
    }

    /// Password authentication.
    pub fn password(mut self, password: impl Into<Secret>) -> Self {
        self.auth = Auth::Password(password.into());
        self
    }

    /// Key-pair authentication with an RSA private key in PEM form (JWT lifetime 60 seconds). For an encrypted key, also
    /// call [`Config::private_key_passphrase`].
    pub fn private_key_pem(mut self, pem: impl Into<Secret>) -> Self {
        let passphrase = match &self.auth {
            Auth::KeyPair { passphrase, .. } => passphrase.clone(),
            Auth::Password(_) => None,
        };
        self.auth = Auth::KeyPair {
            private_key_pem: pem.into(),
            passphrase,
            lifetime: Duration::from_secs(60),
        };
        self
    }

    /// Passphrase of an encrypted PKCS#8 private key. Call it before or after [`Config::private_key_pem`].
    pub fn private_key_passphrase(mut self, passphrase: impl Into<Secret>) -> Self {
        match &mut self.auth {
            Auth::KeyPair { passphrase: p, .. } => *p = Some(passphrase.into()),
            Auth::Password(_) => {
                // 키를 나중에 정하는 쪽도 되게, 빈 키로 키 쌍 인증을 먼저 둔다(키가 비면 로그인 전에 설정 오류).
                self.auth = Auth::KeyPair {
                    private_key_pem: Secret::new(""),
                    passphrase: Some(passphrase.into()),
                    lifetime: Duration::from_secs(60),
                };
            }
        }
        self
    }

    /// Port.
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Scheme.
    pub fn protocol(mut self, protocol: Protocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// Initial database.
    pub fn database(mut self, v: impl Into<String>) -> Self {
        self.database = Some(v.into());
        self
    }

    /// Initial schema.
    pub fn schema(mut self, v: impl Into<String>) -> Self {
        self.schema = Some(v.into());
        self
    }

    /// Initial warehouse.
    pub fn warehouse(mut self, v: impl Into<String>) -> Self {
        self.warehouse = Some(v.into());
        self
    }

    /// Initial role.
    pub fn role(mut self, v: impl Into<String>) -> Self {
        self.role = Some(v.into());
        self
    }

    /// One session parameter to set at login.
    pub fn session_parameter(
        mut self,
        name: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        self.session_parameters.insert(name.into(), value.into());
        self
    }

    /// An extra CA to trust (PEM text).
    pub fn add_root_certificate_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.tls.extra_ca_pem.push(pem.into());
        self
    }

    /// Whether to trust the operating system's root certificates.
    pub fn native_roots(mut self, on: bool) -> Self {
        self.tls.native_roots = on;
        self
    }

    /// Connect to this IP instead of resolving the host.
    pub fn resolve_to(mut self, ip: IpAddr) -> Self {
        self.resolve_to = Some(ip);
        self
    }

    /// Preferred result format.
    pub fn result_format(mut self, f: ResultFormat) -> Self {
        self.result_format = f;
        self
    }

    /// Time limit for a whole statement.
    pub fn query_timeout(mut self, d: Duration) -> Self {
        self.query_timeout = Some(d);
        self
    }

    /// Time limit for the login.
    pub fn login_timeout(mut self, d: Duration) -> Self {
        self.login_timeout = d;
        self
    }

    /// Heartbeat interval.
    pub fn keep_alive(mut self, every: Duration) -> Self {
        self.keep_alive = Some(every);
        self
    }

    /// Application name.
    pub fn application(mut self, name: impl Into<String>) -> Self {
        self.application = Some(name.into());
        self
    }

    /// `scheme://host:port` (끝 슬래시 없음). 설정을 검사한다.
    pub(crate) fn base_url(&self) -> crate::Result<String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err(crate::Error::Config("host is empty".into()));
        }
        if host.contains(['/', ' ', '?', '#', '@']) || host.contains("://") {
            return Err(crate::Error::Config(format!(
                "host must be a bare name or address, not a URL: {host:?}"
            )));
        }
        if self.user.trim().is_empty() {
            return Err(crate::Error::Config("user is empty".into()));
        }
        let (scheme, default_port) = match self.protocol {
            Protocol::Https => ("https", 443),
            Protocol::Http => ("http", 80),
        };
        let port = self.port.unwrap_or(default_port);
        // IPv6 리터럴은 괄호로 감싼다.
        let host_part = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        Ok(format!("{scheme}://{host_part}:{port}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_and_checks() {
        let c = Config::new("acme-lake.example.com", "acme", "u");
        assert_eq!(c.base_url().unwrap(), "https://acme-lake.example.com:443");
        let c = Config::new("127.0.0.1", "a", "u")
            .protocol(Protocol::Http)
            .port(8080);
        assert_eq!(c.base_url().unwrap(), "http://127.0.0.1:8080");
        let c = Config::new("::1", "a", "u").port(8443);
        assert_eq!(c.base_url().unwrap(), "https://[::1]:8443");
        assert!(Config::new("", "a", "u").base_url().is_err());
        assert!(Config::new("https://x", "a", "u").base_url().is_err());
        assert!(Config::new("x", "a", " ").base_url().is_err());
    }

    #[test]
    fn secrets_are_not_printed() {
        let c = Config::new("h", "a", "u").password("very-secret-pw");
        let text = format!("{c:?}");
        assert!(!text.contains("very-secret-pw"), "{text}");
        assert!(text.contains("Secret(***)"));
        let k = Config::new("h", "a", "u")
            .private_key_pem("pem-body-secret")
            .private_key_passphrase("pass-secret");
        let text = format!("{k:?}");
        assert!(
            !text.contains("pem-body-secret") && !text.contains("pass-secret"),
            "{text}"
        );
    }

    #[test]
    fn result_format_default_depends_on_the_host() {
        assert_eq!(
            Config::new("acme-lake.example.com", "a", "u").result_format,
            ResultFormat::Arrow
        );
        assert_eq!(
            Config::new("xy12345.eu-west-1.SnowflakeComputing.com.", "a", "u").result_format,
            ResultFormat::ServerDefault
        );
        // 이름 일부만 같은 것은 아니다.
        assert_eq!(
            Config::new("snowflakecomputing.com.example.org", "a", "u").result_format,
            ResultFormat::Arrow
        );
    }

    #[test]
    fn passphrase_can_come_before_or_after_the_key() {
        for c in [
            Config::new("h", "a", "u")
                .private_key_pem("k")
                .private_key_passphrase("p"),
            Config::new("h", "a", "u")
                .private_key_passphrase("p")
                .private_key_pem("k"),
        ] {
            let Auth::KeyPair {
                private_key_pem,
                passphrase,
                ..
            } = &c.auth
            else {
                panic!("key pair expected")
            };
            assert_eq!(private_key_pem.expose(), "k");
            assert_eq!(passphrase.as_ref().map(Secret::expose), Some("p"));
        }
    }
}
