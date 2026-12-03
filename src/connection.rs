//! A connection (server session): login, queries, result chunks, token renewal, heartbeat, close.
//!
//! | Step | HTTP request |
//! |---|---|
//! | login | `POST /session/v1/login-request?request_id=…&databaseName=…&schemaName=…&warehouse=…&roleName=…` |
//! | token renewal (session token expired, 390112) | `POST /session/token-request` (master token, `requestType = RENEW`) |
//! | heartbeat | `POST /session/heartbeat` |
//! | close | `POST /session?delete=true` |
//! | query | `POST /queries/v1/query-request?requestId=…&request_guid=…` |
//! | result of a running statement (333333, 333334) | `GET /queries/{id}/result` (the response's `getResultUrl`) |
//! | time limit passed → cancel | `POST /queries/v1/abort-request` |
//! | result chunk | `GET` the response's `chunks[].url` as given (with `chunkHeaders`), no `Authorization` |
//!
//! 연결(세션) — 로그인, 질의, 결과 조각, 토큰 갱신, 하트비트, 닫기. 쓰는 경로는 위 표와 같다.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use hyper::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value as Json};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::auth;
use crate::config::{Auth, Config, ResultFormat};
use crate::error::from_envelope;
use crate::params::Params;
use crate::put::{self, Sent, UploadData};
use crate::result::{
    inline_batches, json_chunk_rows, read_ipc, rows_affected, QueryResult, ResultData, RowBuilder,
    WireFormat,
};
use crate::transport::{encode_query_value, Transport};
use crate::{Error, Result};

/// The client name sent at login (`CLIENT_APP_ID`). YakLake servers know this name as a Rust client that reads Arrow.
pub const CLIENT_APP_ID: &str = "YakLakeRust";
/// The YakLake session parameter that carries this client's result-format preference (`ARROW` or `JSON`). Not sent
/// with [`ResultFormat::ServerDefault`].
pub const RESULT_FORMAT_PARAM: &str = "YAKLAKE_RUST_QUERY_RESULT_FORMAT";
/// The client version sent at login (`CLIENT_APP_VERSION`).
pub const CLIENT_VERSION: &str = concat!("rustflake-client/", env!("CARGO_PKG_VERSION"));

const CODE_IN_PROGRESS: &str = "333333";
const CODE_IN_PROGRESS_ASYNC: &str = "333334";
const CODE_SESSION_EXPIRED: &str = "390112";

/// 응답 봉투.
#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Json,
}

impl Envelope {
    fn into_error(self) -> Error {
        from_envelope(self.code.as_deref(), self.message.as_deref(), &self.data)
    }

    fn in_progress(&self) -> bool {
        self.success
            && matches!(
                self.code.as_deref(),
                Some(CODE_IN_PROGRESS | CODE_IN_PROGRESS_ASYNC)
            )
    }
}

/// The session's current names (from the login, then updated after every statement).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionInfo {
    /// Current database.
    pub database: Option<String>,
    /// Current schema.
    pub schema: Option<String>,
    /// Current warehouse.
    pub warehouse: Option<String>,
    /// Current role.
    pub role: Option<String>,
}

struct Tokens {
    session: String,
    master: String,
}

struct Inner {
    transport: Transport,
    base: String,
    tokens: Mutex<Tokens>,
    session_id: i64,
    server_version: String,
    info: StdMutex<SessionInfo>,
    closed: AtomicBool,
    sequence: AtomicU64,
    query_timeout: Option<Duration>,
    chunk_prefetch: usize,
    keep_alive: StdMutex<Option<JoinHandle<()>>>,
}

/// One server session. Clones share the same session (`Arc`). Call [`Connection::close`] when done to delete the
/// server session; if the last clone is dropped without it, the client tries once to delete it on the running tokio
/// runtime.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("base", &self.inner.base)
            .field("session_id", &self.inner.session_id)
            .finish_non_exhaustive()
    }
}

fn token_header(t: &str) -> String {
    format!("Snowflake Token=\"{t}\"")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// gzip 으로 온 조각(머리 바이트 1f 8b)이면 푼다. JSON 행(`[` 로 시작)·Arrow IPC(0xFFFFFFFF 로 시작)는 그대로 둔다.
fn gunzip_if_needed(body: bytes::Bytes) -> Result<bytes::Bytes> {
    if !body.starts_with(&[0x1f, 0x8b]) {
        return Ok(body);
    }
    let mut out = Vec::with_capacity(body.len() * 4);
    std::io::Read::read_to_end(&mut flate2::read::MultiGzDecoder::new(&body[..]), &mut out)
        .map_err(|e| Error::protocol(format!("a gzip result chunk could not be read: {e}")))?;
    Ok(bytes::Bytes::from(out))
}

/// 암호화 자료가 실제로 있는가(null·빈 배열·null 만 든 배열은 없음).
fn has_material(v: &Json) -> bool {
    match v {
        Json::Null => false,
        Json::Array(items) => items.iter().any(has_material),
        _ => true,
    }
}

/// 응답 → 봉투(HTTP 200 이 아니거나 JSON 이 아니면 오류).
fn parse_envelope(resp: crate::transport::Response) -> Result<Envelope> {
    if resp.status != hyper::StatusCode::OK {
        return Err(http_error(resp.status.as_u16(), &resp.body));
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| Error::protocol(format!("response is not a JSON envelope: {e}")))
}

pub(crate) fn http_error(status: u16, body: &[u8]) -> Error {
    let text: String = String::from_utf8_lossy(body).chars().take(200).collect();
    Error::Http {
        status,
        body: text.trim().to_string(),
    }
}

/// 로그인 본문.
fn login_body(config: &Config, auth_fields: Map<String, Json>) -> Json {
    let wanted = match config.result_format {
        ResultFormat::Arrow => Some("ARROW"),
        ResultFormat::Json => Some("JSON"),
        // YakLake 전용 파라미터를 모르는 서버에는 보내지 않는다.
        ResultFormat::ServerDefault => None,
    };
    let mut params = Map::new();
    if let Some(w) = wanted {
        params.insert(RESULT_FORMAT_PARAM.into(), Json::String(w.into()));
    }
    // 설정의 세션 파라미터가 이긴다(결과 형식 파라미터를 직접 적었으면 그 값).
    for (k, v) in &config.session_parameters {
        params.insert(k.clone(), v.clone());
    }
    let mut data = Map::new();
    data.insert("CLIENT_APP_ID".into(), json!(CLIENT_APP_ID));
    data.insert("CLIENT_APP_VERSION".into(), json!(CLIENT_VERSION));
    data.insert("ACCOUNT_NAME".into(), json!(config.account));
    data.insert("LOGIN_NAME".into(), json!(config.user));
    data.extend(auth_fields);
    data.insert(
        "CLIENT_ENVIRONMENT".into(),
        json!({
            "APPLICATION": config.application.clone().unwrap_or_else(|| CLIENT_APP_ID.to_string()),
            "OS": std::env::consts::OS,
            "OS_ARCH": std::env::consts::ARCH,
            "LOGIN_TIMEOUT": config.login_timeout.as_secs(),
        }),
    );
    data.insert("SESSION_PARAMETERS".into(), Json::Object(params));
    json!({ "data": Json::Object(data) })
}

fn login_path(config: &Config) -> String {
    let mut path = format!("/session/v1/login-request?request_id={}", new_id());
    for (key, value) in [
        ("databaseName", &config.database),
        ("schemaName", &config.schema),
        ("warehouse", &config.warehouse),
        ("roleName", &config.role),
    ] {
        if let Some(v) = value.as_deref().filter(|v| !v.trim().is_empty()) {
            path.push('&');
            path.push_str(key);
            path.push('=');
            path.push_str(&encode_query_value(v));
        }
    }
    path
}

impl Connection {
    /// Logs in and opens a session.
    pub async fn connect(config: Config) -> Result<Connection> {
        let base = config.base_url()?;
        let transport = Transport::new(&config)?;
        let limit = config.login_timeout;
        match tokio::time::timeout(limit, Self::login(config, base, transport)).await {
            Ok(r) => r,
            Err(_) => Err(Error::Timeout("the login")),
        }
    }

    async fn login(config: Config, base: String, transport: Transport) -> Result<Connection> {
        let mut auth_fields = Map::new();
        match &config.auth {
            Auth::Password(pw) => {
                auth_fields.insert("PASSWORD".into(), json!(pw.expose()));
            }
            Auth::KeyPair {
                private_key_pem,
                passphrase,
                lifetime,
            } => {
                let key = auth::load_rsa_key(
                    private_key_pem.expose(),
                    passphrase.as_ref().map(|p| p.expose()),
                )?;
                let jwt = auth::make_jwt(&key, &config.account, &config.user, *lifetime)?;
                // 키 쌍 로그인의 인증기 이름(프로토콜 상수).
                auth_fields.insert("AUTHENTICATOR".into(), json!("SNOWFLAKE_JWT"));
                auth_fields.insert("TOKEN".into(), json!(jwt));
            }
        }
        let body = login_body(&config, auth_fields);
        let url = format!("{base}{}", login_path(&config));
        let payload = serde_json::to_vec(&body).map_err(|e| Error::protocol(e.to_string()))?;
        let resp = transport
            .send(Method::POST, &url, None, Some(payload), &[])
            .await?;
        let env = parse_envelope(resp)?;
        if !env.success {
            return Err(env.into_error());
        }
        let d = &env.data;
        let text = |k: &str| d.get(k).and_then(Json::as_str).map(str::to_string);
        let session =
            text("token").ok_or_else(|| Error::protocol("login response has no token"))?;
        let master = text("masterToken")
            .ok_or_else(|| Error::protocol("login response has no masterToken"))?;
        let session_id = d
            .get("sessionId")
            .and_then(Json::as_i64)
            .unwrap_or_default();
        let si = d.get("sessionInfo").cloned().unwrap_or(Json::Null);
        let name = |k: &str| si.get(k).and_then(Json::as_str).map(str::to_string);
        let info = SessionInfo {
            database: name("databaseName"),
            schema: name("schemaName"),
            warehouse: name("warehouseName"),
            role: name("roleName"),
        };
        let inner = Arc::new(Inner {
            transport,
            base,
            tokens: Mutex::new(Tokens { session, master }),
            session_id,
            server_version: text("serverVersion").unwrap_or_default(),
            info: StdMutex::new(info),
            closed: AtomicBool::new(false),
            sequence: AtomicU64::new(0),
            query_timeout: config.query_timeout,
            chunk_prefetch: config.chunk_prefetch.max(1),
            keep_alive: StdMutex::new(None),
        });
        if let Some(every) = config.keep_alive.filter(|d| !d.is_zero()) {
            let weak = Arc::downgrade(&inner);
            let handle = tokio::spawn(async move {
                let mut tick = tokio::time::interval(every);
                tick.tick().await;
                loop {
                    tick.tick().await;
                    let Some(inner) = weak.upgrade() else { break };
                    if inner.closed.load(Ordering::Acquire) {
                        break;
                    }
                    // 실패해도 다음 박자에 다시 한다(세션이 끝났으면 다음 문장이 그 오류를 받는다).
                    let _ = Connection { inner }.heartbeat().await;
                }
            });
            *inner.keep_alive.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        }
        Ok(Connection { inner })
    }

    /// Server session id.
    pub fn session_id(&self) -> i64 {
        self.inner.session_id
    }

    /// Server version.
    pub fn server_version(&self) -> &str {
        &self.inner.server_version
    }

    /// Current database, schema, warehouse and role (as of the last response).
    pub fn session_info(&self) -> SessionInfo {
        self.inner
            .info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Runs one statement and returns the whole result (all chunks downloaded).
    pub async fn query(&self, sql: &str, params: impl Into<Params>) -> Result<QueryResult> {
        let params = params.into();
        let fut = self.run(sql, &params);
        match self.inner.query_timeout {
            Some(limit) => match tokio::time::timeout(limit, fut).await {
                Ok(r) => r,
                Err(_) => Err(Error::Timeout("the query result")),
            },
            None => fut.await,
        }
    }

    /// Runs a statement and returns the number of affected rows (0 when it is not DML).
    pub async fn execute(&self, sql: &str, params: impl Into<Params>) -> Result<u64> {
        Ok(self.query(sql, params).await?.rows_affected.unwrap_or(0))
    }

    /// Runs a query and returns the Arrow record batches exactly as the server sent them. If the server sent this
    /// statement as JSON (DML, DDL, SHOW, or a connection that prefers JSON), returns [`Error::Protocol`].
    pub async fn query_arrow(
        &self,
        sql: &str,
        params: impl Into<Params>,
    ) -> Result<Vec<arrow::record_batch::RecordBatch>> {
        let r = self.query(sql, params).await?;
        if r.format != WireFormat::Arrow {
            return Err(Error::protocol(
                "the server sent this result as JSON (Arrow is used for queries when connected with ResultFormat::Arrow)",
            ));
        }
        Ok(r.batches)
    }

    /// Starts a transaction (`BEGIN`).
    pub async fn begin(&self) -> Result<()> {
        self.query("BEGIN", ()).await.map(drop)
    }

    /// Commits (`COMMIT`).
    pub async fn commit(&self) -> Result<()> {
        self.query("COMMIT", ()).await.map(drop)
    }

    /// Rolls back (`ROLLBACK`).
    pub async fn rollback(&self) -> Result<()> {
        self.query("ROLLBACK", ()).await.map(drop)
    }

    /// Sends a heartbeat (keeps an idle session alive).
    pub async fn heartbeat(&self) -> Result<()> {
        let env = self
            .call(Method::POST, "/session/heartbeat", Some(json!({})))
            .await?;
        if env.success {
            Ok(())
        } else {
            Err(env.into_error())
        }
    }

    /// Deletes the server session. Calling it again does nothing.
    pub async fn close(&self) -> Result<()> {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        if let Some(h) = self
            .inner
            .keep_alive
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
        let token = self.inner.tokens.lock().await.session.clone();
        let url = format!(
            "{}/session?delete=true&request_id={}",
            self.inner.base,
            new_id()
        );
        let resp = self
            .inner
            .transport
            .send(
                Method::POST,
                &url,
                Some(&token_header(&token)),
                Some(b"{}".to_vec()),
                &[],
            )
            .await?;
        let env = parse_envelope(resp)?;
        if env.success {
            Ok(())
        } else {
            Err(env.into_error())
        }
    }

    /// 세션 토큰으로 요청 하나. 세션 토큰이 만료됐으면(390112) 마스터 토큰으로 갱신하고 한 번 다시 보낸다.
    async fn call(&self, method: Method, path: &str, body: Option<Json>) -> Result<Envelope> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        let payload = match &body {
            Some(b) => Some(serde_json::to_vec(b).map_err(|e| Error::protocol(e.to_string()))?),
            None => None,
        };
        let url = format!("{}{path}", self.inner.base);
        for attempt in 0..2 {
            let token = self.inner.tokens.lock().await.session.clone();
            let resp = self
                .inner
                .transport
                .send(
                    method.clone(),
                    &url,
                    Some(&token_header(&token)),
                    payload.clone(),
                    &[],
                )
                .await?;
            let env = parse_envelope(resp)?;
            if !env.success && env.code.as_deref() == Some(CODE_SESSION_EXPIRED) && attempt == 0 {
                self.renew(&token).await?;
                continue;
            }
            return Ok(env);
        }
        Err(Error::protocol("session token renewal did not take"))
    }

    /// 마스터 토큰으로 세션 토큰을 새로 받는다(다른 작업이 이미 바꿨으면 그대로 둔다).
    async fn renew(&self, old: &str) -> Result<()> {
        let mut tokens = self.inner.tokens.lock().await;
        if tokens.session != old {
            return Ok(());
        }
        let url = format!(
            "{}/session/token-request?requestId={}",
            self.inner.base,
            new_id()
        );
        let body = json!({"oldSessionToken": old, "requestType": "RENEW"});
        let payload = serde_json::to_vec(&body).map_err(|e| Error::protocol(e.to_string()))?;
        let resp = self
            .inner
            .transport
            .send(
                Method::POST,
                &url,
                Some(&token_header(&tokens.master)),
                Some(payload),
                &[],
            )
            .await?;
        let env = parse_envelope(resp)?;
        if !env.success {
            return Err(env.into_error());
        }
        let d = &env.data;
        let session = d
            .get("sessionToken")
            .or_else(|| d.get("token"))
            .and_then(Json::as_str)
            .ok_or_else(|| Error::protocol("token response has no sessionToken"))?;
        tokens.session = session.to_string();
        if let Some(m) = d.get("masterToken").and_then(Json::as_str) {
            tokens.master = m.to_string();
        }
        Ok(())
    }

    async fn run(&self, sql: &str, params: &Params) -> Result<QueryResult> {
        let data = self.request(sql, params).await?;
        // PUT: 서버는 바이트를 옮기지 않고 전송 필드로 답한다 — 드라이버가 올리고 결과 행을 만든다(put.rs).
        match data.get("command").and_then(Json::as_str) {
            Some("UPLOAD") => return self.upload(sql, params, data).await,
            Some("DOWNLOAD") => {
                return Err(Error::protocol(
                    "GET (download from a stage) is not supported by this driver release yet",
                ));
            }
            _ => {}
        }
        let data: ResultData = serde_json::from_value(data)
            .map_err(|e| Error::protocol(format!("query result shape: {e}")))?;
        self.update_names(&data);
        self.collect(data).await
    }

    /// 문장 하나를 보내고 끝난 응답의 `data` 를 돌려준다(진행 중이면 결과 주소를 다시 묻는다, 실패 봉투는 오류).
    async fn request(&self, sql: &str, params: &Params) -> Result<Json> {
        let request_id = new_id();
        let seq = self.inner.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let mut body = json!({
            "sqlText": sql,
            "asyncExec": false,
            "sequenceId": seq,
            "querySubmissionTime": now_ms(),
            "queryContextDTO": {"entries": []},
        });
        if let Some(b) = params.to_wire()? {
            body["bindings"] = b;
        }
        let path = format!(
            "/queries/v1/query-request?requestId={request_id}&request_guid={}",
            new_id()
        );
        let aborter = AbortOnDrop {
            conn: Some(self.clone()),
            request_id: request_id.clone(),
        };
        let mut env = self.call(Method::POST, &path, Some(body)).await?;
        // 진행 중이면 결과 주소를 다시 묻는다(서버가 롱폴링으로 기다려 준다).
        while env.in_progress() {
            let qid = env
                .data
                .get("queryId")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string();
            let url = env
                .data
                .get("getResultUrl")
                .and_then(Json::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("/queries/{qid}/result"));
            if !url.starts_with('/') {
                return Err(Error::protocol(format!(
                    "getResultUrl is not a path: {url:?}"
                )));
            }
            env = self.call(Method::GET, &url, None).await?;
        }
        aborter.disarm();
        if !env.success {
            return Err(env.into_error());
        }
        Ok(env.data)
    }

    /// PUT 의 올리기(put.rs 머리 설명의 순서). 결과 행 = 파일마다 하나, 서버가 준 rowtype(8열)에 채운다.
    async fn upload(&self, sql: &str, params: &Params, data: Json) -> Result<QueryResult> {
        let d: UploadData = serde_json::from_value(data.clone())
            .map_err(|e| Error::protocol(format!("PUT answer shape: {e}")))?;
        // 클라이언트 쪽 암호화를 요구하는 스테이지(암호화 자료가 실린 답)는 이 판이 다루지 않는다 — 암호화하지 않고 올리면
        // 받는 쪽에서 쓸 수 없는 파일이 되므로 아무것도 올리기 전에 멈춘다.
        if d.encryption_material.as_ref().is_some_and(has_material) {
            return Err(Error::protocol(
                "PUT to a stage that needs client-side encryption is not supported by this client release",
            ));
        }
        if d.stage_info.location_type != "GCS" {
            return Err(Error::protocol(format!(
                "PUT answer names a storage this driver does not use: {:?}",
                d.stage_info.location_type
            )));
        }
        let head: ResultData = serde_json::from_value(data)
            .map_err(|e| Error::protocol(format!("PUT answer shape: {e}")))?;
        self.update_names(&head);
        let pattern = d
            .src_locations
            .first()
            .cloned()
            .ok_or_else(|| Error::protocol("PUT answer has no src_locations"))?;
        let overwrite = d.overwrite.unwrap_or(false);
        let mut cells = Vec::new();
        for path in put::expand_local(&pattern)? {
            let p = put::plan_file(&path, &d)?;
            let mut url = if put::first_url_fits(&pattern, &p) {
                d.stage_info.presigned_url.clone()
            } else {
                None
            };
            let mut status = None;
            for _ in 0..2 {
                let u = match url.take() {
                    Some(u) => u,
                    None => self.file_url(sql, params, &p.target).await?,
                };
                match put::send_file(&self.inner.transport, &u, &p, overwrite).await? {
                    Sent::Uploaded => status = Some("UPLOADED"),
                    Sent::Skipped => status = Some("SKIPPED"),
                    // 이 URL 은 안 된다(만료·이름 없음·이름 바뀜): 이 파일의 URL 을 새로 받아 한 번 더.
                    Sent::NewUrl => continue,
                }
                break;
            }
            let status = status.ok_or_else(|| {
                Error::protocol(format!(
                    "the server refused the upload URL of {} twice (HTTP 400)",
                    p.target
                ))
            })?;
            cells.push(vec![
                Some(p.source.clone()),
                Some(p.target.clone()),
                Some(p.source_size.to_string()),
                Some(p.bytes.len().to_string()),
                Some(p.source_compression.name().to_string()),
                Some(p.target_compression.name().to_string()),
                Some(status.to_string()),
                Some(String::new()),
            ]);
        }
        let builder = RowBuilder::new(head.rowtype.clone());
        let mut rows = Vec::new();
        builder.json_rows(cells, &mut rows)?;
        Ok(QueryResult {
            query_id: head.query_id,
            statement_type_id: head.statement_type_id,
            columns: builder.columns.clone(),
            rows,
            format: WireFormat::Json,
            batches: Vec::new(),
            rows_affected: None,
        })
    }

    /// 파일 하나의 올리기 URL: 같은 스테이지·선택으로 그 파일 이름의 PUT 을 다시 보낸다(서버가 같은 세션의 앞 PUT 에 견준다).
    async fn file_url(&self, sql: &str, params: &Params, name: &str) -> Result<String> {
        let data = self.request(&put::per_file_sql(sql, name)?, params).await?;
        if data.get("command").and_then(Json::as_str) != Some("UPLOAD") {
            return Err(Error::protocol(
                "the per-file PUT was not answered with UPLOAD",
            ));
        }
        data.pointer("/stageInfo/presignedUrl")
            .and_then(Json::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::protocol(format!("the per-file PUT gave no URL for {name}")))
    }

    fn update_names(&self, d: &ResultData) {
        let mut info = self.inner.info.lock().unwrap_or_else(|e| e.into_inner());
        info.database = d.final_database_name.clone();
        info.schema = d.final_schema_name.clone();
        info.warehouse = d.final_warehouse_name.clone();
        info.role = d.final_role_name.clone();
    }

    /// 첫 부분 + 조각 → 결과.
    async fn collect(&self, data: ResultData) -> Result<QueryResult> {
        let format = data.format();
        let builder = RowBuilder::new(data.rowtype.clone());
        let mut rows = Vec::new();
        let mut batches = Vec::new();
        match format {
            WireFormat::Json => builder.json_rows(data.rowset.clone(), &mut rows)?,
            WireFormat::Arrow => {
                for b in inline_batches(&data)? {
                    builder.arrow_rows(&b, &mut rows)?;
                    batches.push(b);
                }
            }
        }
        if let Some(chunks) = data.chunks.as_ref().filter(|c| !c.is_empty()) {
            let headers: Vec<(String, String)> = data
                .chunk_headers
                .clone()
                .unwrap_or_default()
                .into_iter()
                .collect();
            let transport = self.inner.transport.clone();
            // 순서는 지키고 동시에 chunk_prefetch 개까지 내려받는다.
            let mut bodies = futures::stream::iter(chunks.iter().cloned())
                .map(|c| {
                    let transport = transport.clone();
                    let headers = headers.clone();
                    async move {
                        let resp = transport
                            .send(Method::GET, &c.url, None, None, &headers)
                            .await?;
                        if resp.status != hyper::StatusCode::OK {
                            return Err(http_error(resp.status.as_u16(), &resp.body));
                        }
                        Ok::<_, Error>((c, gunzip_if_needed(resp.body)?))
                    }
                })
                .buffered(self.inner.chunk_prefetch);
            while let Some(item) = bodies.next().await {
                let (chunk, body) = item?;
                let before = rows.len();
                match format {
                    WireFormat::Json => builder.json_rows(json_chunk_rows(&body)?, &mut rows)?,
                    WireFormat::Arrow => {
                        for b in read_ipc(&body)? {
                            builder.arrow_rows(&b, &mut rows)?;
                            batches.push(b);
                        }
                    }
                }
                let got = (rows.len() - before) as u64;
                if chunk.row_count != 0 && got != chunk.row_count {
                    return Err(Error::protocol(format!(
                        "a result chunk had {got} rows but the server announced {}",
                        chunk.row_count
                    )));
                }
            }
        }
        let affected = rows_affected(data.statement_type_id, data.stats, &rows);
        Ok(QueryResult {
            query_id: data.query_id,
            statement_type_id: data.statement_type_id,
            columns: builder.columns.clone(),
            rows,
            format,
            batches,
            rows_affected: affected,
        })
    }

    /// 문장 멈추기(requestId 로). 실패는 무시한다.
    async fn abort(&self, request_id: &str) {
        let body = json!({"requestId": request_id});
        let _ = self
            .call(Method::POST, "/queries/v1/abort-request", Some(body))
            .await;
    }
}

/// 질의를 기다리다 버려지면(시간 한도 넘김·호출하는 쪽이 퓨처를 버림) 서버 문장을 멈춘다.
struct AbortOnDrop {
    conn: Option<Connection>,
    request_id: String,
}

impl AbortOnDrop {
    fn disarm(mut self) {
        self.conn = None;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let rid = std::mem::take(&mut self.request_id);
                rt.spawn(async move { conn.abort(&rid).await });
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(h) = self.keep_alive.get_mut().map(Option::take).ok().flatten() {
            h.abort();
        }
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // close 를 부르지 않고 버렸다: 실행 중인 tokio 가 있으면 서버 세션 지우기를 한 번 보낸다.
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(tokens) = self.tokens.try_lock() else {
            return;
        };
        let token = tokens.session.clone();
        drop(tokens);
        let transport = self.transport.clone();
        let url = format!("{}/session?delete=true&request_id={}", self.base, new_id());
        rt.spawn(async move {
            let _ = transport
                .send(
                    Method::POST,
                    &url,
                    Some(&token_header(&token)),
                    Some(b"{}".to_vec()),
                    &[],
                )
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_body_carries_the_fields_the_server_reads() {
        let c = Config::new("h", "acme", "ADMIN")
            .database("DB 1")
            .role("R")
            .session_parameter("TIMEZONE", "UTC");
        let mut auth = Map::new();
        auth.insert("PASSWORD".into(), json!("pw"));
        let b = login_body(&c, auth);
        let d = &b["data"];
        assert_eq!(d["CLIENT_APP_ID"], CLIENT_APP_ID);
        assert_eq!(d["CLIENT_APP_VERSION"], CLIENT_VERSION);
        assert_eq!(d["ACCOUNT_NAME"], "acme");
        assert_eq!(d["LOGIN_NAME"], "ADMIN");
        assert_eq!(d["PASSWORD"], "pw");
        assert_eq!(d["SESSION_PARAMETERS"][RESULT_FORMAT_PARAM], "ARROW");
        assert_eq!(d["SESSION_PARAMETERS"]["TIMEZONE"], "UTC");
        let j = login_body(&c.clone().result_format(ResultFormat::Json), Map::new());
        assert_eq!(j["data"]["CLIENT_APP_ID"], CLIENT_APP_ID);
        assert_eq!(j["data"]["SESSION_PARAMETERS"][RESULT_FORMAT_PARAM], "JSON");
        assert!(
            !j.to_string().contains("\"Go\""),
            "never logs in under another driver's name"
        );
        let p = login_path(&c);
        assert!(
            p.starts_with("/session/v1/login-request?request_id="),
            "{p}"
        );
        assert!(p.ends_with("&databaseName=DB%201&roleName=R"), "{p}");
    }

    #[test]
    fn server_default_sends_no_result_format_parameter() {
        let c = Config::new("xy12345.snowflakecomputing.com", "xy12345", "U");
        assert_eq!(c.result_format, ResultFormat::ServerDefault);
        let b = login_body(&c, Map::new());
        assert!(b["data"]["SESSION_PARAMETERS"]
            .get(RESULT_FORMAT_PARAM)
            .is_none());
        // 직접 고르면 보낸다.
        let a = login_body(&c.result_format(ResultFormat::Arrow), Map::new());
        assert_eq!(
            a["data"]["SESSION_PARAMETERS"][RESULT_FORMAT_PARAM],
            "ARROW"
        );
    }

    #[test]
    fn gzip_chunks_are_unpacked_and_others_left_alone() {
        use std::io::Write as _;
        let rows = br#"["1","a"],["2","b"]"#;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(rows).unwrap();
        let packed = bytes::Bytes::from(gz.finish().unwrap());
        assert_eq!(&gunzip_if_needed(packed).unwrap()[..], rows);
        let plain = bytes::Bytes::from_static(rows);
        assert_eq!(gunzip_if_needed(plain.clone()).unwrap(), plain);
        let broken = bytes::Bytes::from_static(&[0x1f, 0x8b, 0x08, 0x00]);
        assert!(gunzip_if_needed(broken).is_err());
    }

    #[test]
    fn encryption_material_detection() {
        assert!(!has_material(&Json::Null));
        assert!(!has_material(&json!([null, null])));
        assert!(!has_material(&json!([])));
        assert!(has_material(&json!({"key": "k"})));
        assert!(has_material(&json!([null, {"k": 1}])));
    }

    #[test]
    fn envelope_states() {
        let e: Envelope =
            serde_json::from_value(json!({"success": true, "code": "333334", "message": null,
                                                        "data": {"queryId": "q"}}))
            .unwrap();
        assert!(e.in_progress());
        let e: Envelope =
            serde_json::from_value(json!({"success": false, "code": "333333", "data": {}}))
                .unwrap();
        assert!(!e.in_progress());
        let err = parse_envelope(crate::transport::Response {
            status: hyper::StatusCode::FORBIDDEN,
            body: bytes::Bytes::from_static(b"chunk not found or expired\n"),
        })
        .unwrap_err();
        assert!(matches!(err, Error::Http { status: 403, .. }), "{err}");
    }
}
