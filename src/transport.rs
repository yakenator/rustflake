//! HTTP 전송: hyper 1 클라이언트 + rustls(ring). 인증서 검증은 늘 켠다.
//!
//! - 신뢰 뿌리 = 운영체제 신뢰 저장소(선택) + 설정의 추가 CA. 둘 다 비면 TLS 연결을 만들지 않는다.
//! - 이름 덮어쓰기(`resolve_to`): 설정의 host 만 그 IP 로 풀고, 다른 이름(공유 저장소의 조각 URL 등)은 보통처럼 푼다.
//! - 응답 본문은 그대로 읽는다(gzip 으로 온 결과 조각은 connection.rs 가 푼다). 요청 본문은 평문 JSON 이다.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{header, Method, Request, StatusCode, Uri};
use hyper_util::client::legacy::connect::dns::{GaiResolver, Name};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::CertificateDer;

use crate::config::{Config, Protocol};
use crate::{Error, Result};

/// 드라이버가 보내는 User-Agent.
pub(crate) const USER_AGENT: &str = concat!("rustflake-client/", env!("CARGO_PKG_VERSION"));
/// 프로토콜이 쓰는 Accept 값.
const ACCEPT: &str = "application/snowflake";

/// 이름 풀이: 정한 이름 하나만 고정 IP 로, 나머지는 시스템 풀이.
#[derive(Clone)]
pub(crate) struct Resolver {
    host: String,
    ip: Option<IpAddr>,
    gai: GaiResolver,
}

type ResolveFuture =
    Pin<Box<dyn Future<Output = std::io::Result<std::vec::IntoIter<SocketAddr>>> + Send>>;

impl tower_service::Service<Name> for Resolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::io::Error;
    type Future = ResolveFuture;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, name: Name) -> Self::Future {
        if let Some(ip) = self.ip {
            let wanted = self.host.trim_start_matches('[').trim_end_matches(']');
            if name.as_str().eq_ignore_ascii_case(wanted) {
                // 포트 0 = HttpConnector 가 URL 의 포트를 붙인다.
                return Box::pin(async move { Ok(vec![SocketAddr::new(ip, 0)].into_iter()) });
            }
        }
        let mut gai = self.gai.clone();
        Box::pin(async move {
            let addrs = tower_service::Service::call(&mut gai, name).await?;
            Ok(addrs.collect::<Vec<_>>().into_iter())
        })
    }
}

type HttpsClient = Client<hyper_rustls::HttpsConnector<HttpConnector<Resolver>>, Full<Bytes>>;

/// 응답 하나.
pub(crate) struct Response {
    pub status: StatusCode,
    pub body: Bytes,
}

/// 전송 계층.
#[derive(Clone)]
pub(crate) struct Transport {
    client: HttpsClient,
    timeout: Duration,
}

/// rustls 클라이언트 설정: ring 공급자, 안전한 기본 판(TLS 1.2·1.3), 뿌리 = 시스템 + 추가 CA.
pub(crate) fn tls_config(config: &Config) -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    if config.tls.native_roots {
        let loaded = rustls_native_certs::load_native_certs();
        // 읽지 못한 항목은 건너뛴다(추가 CA 만으로도 붙을 수 있다).
        roots.add_parsable_certificates(loaded.certs);
    }
    for pem in &config.tls.extra_ca_pem {
        let mut n = 0;
        for cert in CertificateDer::pem_slice_iter(pem) {
            let cert =
                cert.map_err(|e| Error::Tls(format!("extra CA is not a PEM certificate: {e}")))?;
            roots
                .add(cert)
                .map_err(|e| Error::Tls(format!("extra CA could not be added: {e}")))?;
            n += 1;
        }
        if n == 0 {
            return Err(Error::Tls(
                "extra CA has no 'BEGIN CERTIFICATE' block".into(),
            ));
        }
    }
    if roots.is_empty() {
        return Err(Error::Tls(
            "no trusted root certificates (the OS trust store is empty or disabled and no extra CA was given)".into(),
        ));
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(format!("TLS versions: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(cfg)
}

impl Transport {
    pub(crate) fn new(config: &Config) -> Result<Transport> {
        let resolver = Resolver {
            host: config.host.trim().to_string(),
            ip: config.resolve_to,
            gai: GaiResolver::new(),
        };
        let mut http = HttpConnector::new_with_resolver(resolver);
        http.enforce_http(false);
        http.set_nodelay(true);
        http.set_connect_timeout(Some(Duration::from_secs(30)));
        // 평문 HTTP 를 고르지 않았으면 TLS 설정을 지금 검사한다(뿌리 없음·CA 틀림을 로그인 전에 알린다).
        let tls = match config.protocol {
            Protocol::Https => tls_config(config)?,
            // 평문 설정이어도 조각 URL 이 https 일 수 있으니 시스템 뿌리로 만든다(없으면 빈 저장소 — https 만 실패).
            Protocol::Http => tls_config(config).unwrap_or_else(|_| empty_tls()),
        };
        let connector = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls)
            .https_or_http()
            .enable_http1()
            .wrap_connector(http);
        let client = Client::builder(TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(8)
            .build(connector);
        Ok(Transport {
            client,
            timeout: config.request_timeout,
        })
    }

    /// 요청 하나. `auth` 는 `Authorization` 헤더 값 전체.
    pub(crate) async fn send(
        &self,
        method: Method,
        url: &str,
        auth: Option<&str>,
        body: Option<Vec<u8>>,
        extra_headers: &[(String, String)],
    ) -> Result<Response> {
        let uri: Uri = url
            .parse()
            .map_err(|e| Error::protocol(format!("bad URL {url:?}: {e}")))?;
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, ACCEPT);
        // 본문 형은 JSON 이 기본, 부르는 쪽이 정하면 그것(PUT 의 파일 올리기 — put.rs).
        let typed = extra_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        if body.is_some() && !typed {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        if let Some(a) = auth {
            b = b.header(header::AUTHORIZATION, a);
        }
        for (k, v) in extra_headers {
            b = b.header(k.as_str(), v.as_str());
        }
        let req = b
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|e| Error::protocol(format!("request could not be built: {e}")))?;
        let fut = async {
            let resp = self.client.request(req).await.map_err(classify)?;
            let status = resp.status();
            let body = resp
                .into_body()
                .collect()
                .await
                .map_err(|e| Error::Transport(format!("reading the response body: {e}")))?
                .to_bytes();
            Ok(Response { status, body })
        };
        match tokio::time::timeout(self.timeout, fut).await {
            Ok(r) => r,
            Err(_) => Err(Error::Timeout("an HTTP response")),
        }
    }
}

fn empty_tls() -> rustls::ClientConfig {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map(|b| {
            b.with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth()
        })
        .unwrap_or_else(|_| {
            // ring 공급자는 기본 판을 늘 지원한다 — 여기에 오지 않는다. 그래도 패닉 대신 같은 꼴을 만든다.
            rustls::ClientConfig::builder()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth()
        })
}

/// hyper 오류 → TLS(인증서) / 전송.
fn classify(e: hyper_util::client::legacy::Error) -> Error {
    let mut text = e.to_string();
    let mut src: Option<&dyn std::error::Error> = std::error::Error::source(&e);
    let mut tls = false;
    while let Some(s) = src {
        let t = s.to_string();
        if s.downcast_ref::<rustls::Error>().is_some()
            || t.contains("certificate")
            || t.contains("InvalidCertificate")
            || t.contains("tls")
        {
            tls = true;
        }
        text.push_str(": ");
        text.push_str(&t);
        src = s.source();
    }
    if tls {
        Error::Tls(text)
    } else {
        Error::Transport(text)
    }
}

/// URL 쿼리 값 인코딩(RFC 3986 의 예약되지 않은 글자만 그대로).
pub(crate) fn encode_query_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(encode_query_value("YAKLAKE_TEST"), "YAKLAKE_TEST");
        assert_eq!(encode_query_value("my db/ä"), "my%20db%2F%C3%A4");
        assert_eq!(encode_query_value("\"Q\"&x=1"), "%22Q%22%26x%3D1");
    }

    #[test]
    fn tls_needs_some_root() {
        let c = Config::new("h", "a", "u").native_roots(false);
        let Err(Error::Tls(m)) = tls_config(&c) else {
            panic!("no roots must be refused")
        };
        assert!(m.contains("no trusted root"), "{m}");
        let bad = Config::new("h", "a", "u")
            .native_roots(false)
            .add_root_certificate_pem("nope");
        assert!(matches!(tls_config(&bad), Err(Error::Tls(_))));
    }

    #[tokio::test]
    async fn resolver_overrides_only_the_configured_host() {
        let mut r = Resolver {
            host: "Lake.Example.TEST".into(),
            ip: Some("127.0.0.1".parse().unwrap()),
            gai: GaiResolver::new(),
        };
        let name: Name = "lake.example.test".parse().unwrap();
        let got: Vec<SocketAddr> = tower_service::Service::call(&mut r, name)
            .await
            .unwrap()
            .collect();
        assert_eq!(got, vec!["127.0.0.1:0".parse::<SocketAddr>().unwrap()]);
        // 다른 이름은 시스템 풀이(여기서는 localhost).
        let other: Name = "localhost".parse().unwrap();
        let got: Vec<SocketAddr> = tower_service::Service::call(&mut r, other)
            .await
            .unwrap()
            .collect();
        assert!(got.iter().all(|a| a.ip().is_loopback()), "{got:?}");
    }
}
