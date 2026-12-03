//! PUT — 로컬 파일을 스테이지에 올린다. YakLake 서버가 받는 방식 그대로다:
//!
//! 1. `PUT 'file://…' @stage …` 를 보통 질의로 보내면 서버는 바이트를 옮기지 않고 `command = "UPLOAD"` 와 전송 필드
//!    (`src_locations`·`autoCompress`·`sourceCompression`·`overwrite`·`stageInfo.presignedUrl`)로 답한다.
//! 2. 드라이버가 로컬 경로를 펼치고(파일 이름의 `*`·`?` 글롭), 파일마다 원본 압축을 가리고, `autoCompress` 이고 압축되지
//!    않은 파일이면 gzip 으로 줄여 이름에 `.gz` 를 붙인다.
//! 3. 첫 답의 URL 을 그대로 쓸 수 있으면(글롭이 아니고, 이름을 바꾸지 않았고, URL 이 있다) 그 URL 로, 아니면 파일마다
//!    `PUT 'file://<올릴 이름>' <같은 스테이지·선택>` 을 다시 보내 그 파일의 URL 을 받는다(서버가 같은 세션의 앞 PUT 에 견준다).
//! 4. URL 에 HTTP PUT(본문 = 올릴 바이트, `x-goog-meta-sfc-digest` = SHA-256 base64). OVERWRITE = FALSE 면
//!    `x-goog-if-generation-match: 0` 을 붙여 이미 있는 파일은 412 → `SKIPPED`. 400 은 'URL 을 다시 받으라'(만료 등)라
//!    파일마다 PUT 을 한 번 다시 보내고, 두 번째도 400 이면 오류.
//! 5. 결과 행은 서버가 준 rowtype(8열: source·target·source_size·target_size·source_compression·target_compression·status·
//!    message)에 드라이버가 채운다.
//!
//! GET(DOWNLOAD)은 아직 없다 — 서버가 DOWNLOAD 로 답하면 [`Error::Protocol`]. 클라이언트 쪽 암호화를 요구하는 스테이지
//! (`encryptionMaterial` 이 실린 답)도 아직 다루지 않는다 — 아무것도 올리기 전에 [`Error::Protocol`].

use std::io::Write as _;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hyper::{Method, StatusCode};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Error, Result};

/// 서버의 UPLOAD 답에서 드라이버가 읽는 칸.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct UploadData {
    #[serde(default)]
    pub src_locations: Vec<String>,
    #[serde(rename = "autoCompress", default = "yes")]
    pub auto_compress: bool,
    #[serde(rename = "sourceCompression", default)]
    pub source_compression: Option<String>,
    #[serde(default)]
    pub overwrite: Option<bool>,
    #[serde(rename = "stageInfo")]
    pub stage_info: UploadStageInfo,
    /// 클라이언트 쪽 암호화 자료(YakLake 는 PUT 에 늘 null). 있으면 올리지 않는다.
    #[serde(rename = "encryptionMaterial", default)]
    pub encryption_material: Option<serde_json::Value>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct UploadStageInfo {
    #[serde(rename = "locationType", default)]
    pub location_type: String,
    #[serde(rename = "presignedUrl", default)]
    pub presigned_url: Option<String>,
}

/// 파일 압축 종류(결과 행의 이름 — 대문자).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compression {
    None,
    Gzip,
    Bz2,
    Zstd,
    Brotli,
    Deflate,
    RawDeflate,
}

impl Compression {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Compression::None => "NONE",
            Compression::Gzip => "GZIP",
            Compression::Bz2 => "BZ2",
            Compression::Zstd => "ZSTD",
            Compression::Brotli => "BROTLI",
            Compression::Deflate => "DEFLATE",
            Compression::RawDeflate => "RAW_DEFLATE",
        }
    }

    /// `SOURCE_COMPRESSION` 의 값(서버가 소문자로 준다) → 종류. `auto_detect` 는 None(내용으로 가린다).
    fn named(s: &str) -> Result<Option<Compression>> {
        Ok(Some(match s.to_ascii_lowercase().as_str() {
            "auto_detect" | "auto" | "" => return Ok(None),
            "none" => Compression::None,
            "gzip" => Compression::Gzip,
            "bz2" => Compression::Bz2,
            "zstd" => Compression::Zstd,
            "brotli" => Compression::Brotli,
            "deflate" => Compression::Deflate,
            "raw_deflate" => Compression::RawDeflate,
            other => {
                return Err(Error::protocol(format!(
                    "unknown sourceCompression {other:?} in the PUT answer"
                )));
            }
        }))
    }

    /// 내용(머리 바이트)과 이름으로 가린다. 모르면 압축 없음.
    pub(crate) fn detect(name: &str, bytes: &[u8]) -> Compression {
        let lower = name.to_ascii_lowercase();
        if bytes.starts_with(&[0x1f, 0x8b]) {
            Compression::Gzip
        } else if bytes.starts_with(b"BZh") {
            Compression::Bz2
        } else if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            Compression::Zstd
        } else if lower.ends_with(".br") {
            Compression::Brotli
        } else if lower.ends_with(".deflate") {
            Compression::Deflate
        } else if lower.ends_with(".raw_deflate") {
            Compression::RawDeflate
        } else {
            Compression::None
        }
    }
}

/// 올릴 파일 하나(드라이버가 정한 것).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Planned {
    pub source: String,
    pub target: String,
    pub source_size: u64,
    pub source_compression: Compression,
    pub target_compression: Compression,
    pub bytes: Vec<u8>,
}

/// `file://` 뒤의 로컬 경로를 파일 목록으로(파일 이름의 `*`·`?` 글롭 — 폴더 부분은 글롭이 아니다). 차례는 이름 순.
pub(crate) fn expand_local(pattern: &str) -> Result<Vec<PathBuf>> {
    let path = Path::new(pattern);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::LocalFile(format!("PUT names no file: {pattern:?}")))?;
    if !name.contains(['*', '?']) {
        return if path.is_file() {
            Ok(vec![path.to_path_buf()])
        } else {
            Err(Error::LocalFile(format!(
                "the local file {pattern:?} does not exist or is not a file"
            )))
        };
    }
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let entries = std::fs::read_dir(&dir)
        .map_err(|e| Error::LocalFile(format!("cannot read the folder {}: {e}", dir.display())))?;
    let mut out = Vec::new();
    for e in entries {
        let e = e.map_err(|e| Error::LocalFile(format!("cannot read {}: {e}", dir.display())))?;
        let Some(n) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if glob_matches(name, &n) && e.path().is_file() {
            out.push(e.path());
        }
    }
    out.sort();
    if out.is_empty() {
        return Err(Error::LocalFile(format!(
            "no local file matches {pattern:?}"
        )));
    }
    Ok(out)
}

/// 파일 이름 하나가 글롭 꼴에 맞는가(`*` = 아무 글, `?` = 글자 하나 — 서버가 PUT 에서 읽는 두 글자와 같다).
pub(crate) fn glob_matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}

/// 파일 하나를 읽고 올릴 꼴을 정한다.
pub(crate) fn plan_file(path: &Path, d: &UploadData) -> Result<Planned> {
    let source = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::LocalFile(format!("not a file name: {}", path.display())))?
        .to_string();
    let bytes = std::fs::read(path)
        .map_err(|e| Error::LocalFile(format!("cannot read {}: {e}", path.display())))?;
    let source_size = bytes.len() as u64;
    let named = Compression::named(d.source_compression.as_deref().unwrap_or("auto_detect"))?;
    let source_compression = named.unwrap_or_else(|| Compression::detect(&source, &bytes));
    if source_compression == Compression::None && d.auto_compress {
        // 머리의 시각 칸은 0(flate2 기본) — 같은 파일은 늘 같은 바이트가 된다(OVERWRITE = FALSE 의 '같은 내용' 비교).
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let gz = enc
            .write_all(&bytes)
            .and_then(|()| enc.finish())
            .map_err(|e| Error::LocalFile(format!("gzip of {source}: {e}")))?;
        return Ok(Planned {
            target: format!("{source}.gz"),
            source,
            source_size,
            source_compression,
            target_compression: Compression::Gzip,
            bytes: gz,
        });
    }
    Ok(Planned {
        target: source.clone(),
        source,
        source_size,
        source_compression,
        target_compression: source_compression,
        bytes,
    })
}

/// 첫 답의 URL 을 이 파일에 그대로 쓸 수 있는가. 서버는 첫 PUT 의 URL 을 그 문장의 파일 이름에 묶어 주고, gzip 내용이 `.gz`
/// 아닌 이름으로 오면 400(새 URL 을 받으라)으로 답한다 — 그런 꼴이면 처음부터 파일마다 PUT 을 다시 보낸다.
pub(crate) fn first_url_fits(pattern: &str, p: &Planned) -> bool {
    let first = Path::new(pattern)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    !first.contains(['*', '?'])
        && first == p.target
        && (p.target_compression != Compression::Gzip || p.target.ends_with(".gz"))
}

/// PUT 문장의 로컬 경로 자리를 `'file://<name>'` 로 바꾼 글(파일마다 다시 보내는 PUT — 스테이지·선택은 처음 글 그대로).
/// 로컬 경로 = `PUT` 낱말 뒤(공백·주석을 건너뛴) 첫 토큰: 작은따옴표 글(`''` 는 따옴표 한 글자) 또는 공백까지의 맨 글.
pub(crate) fn per_file_sql(sql: &str, name: &str) -> Result<String> {
    let bad = || {
        Error::protocol(
            "the PUT statement's local path could not be found to ask for a per-file URL",
        )
    };
    let b = sql.as_bytes();
    let mut i = skip_space(b, 0);
    if !b
        .get(i..i + 3)
        .is_some_and(|w| w.eq_ignore_ascii_case(b"PUT"))
    {
        return Err(bad());
    }
    i = skip_space(b, i + 3);
    let start = i;
    let end = if b.get(i) == Some(&b'\'') {
        let mut k = i + 1;
        loop {
            match b.get(k) {
                None => return Err(bad()),
                Some(b'\'') if b.get(k + 1) == Some(&b'\'') => k += 2,
                Some(b'\'') => break k + 1,
                Some(_) => k += 1,
            }
        }
    } else {
        let mut k = i;
        while k < b.len() && !b[k].is_ascii_whitespace() {
            k += 1;
        }
        k
    };
    if end == start {
        return Err(bad());
    }
    let quoted = name.replace('\'', "''");
    Ok(format!("{}'file://{quoted}'{}", &sql[..start], &sql[end..]))
}

/// 공백과 주석(`--`·`//` 줄 끝까지, `/* */`)을 건너뛴다.
fn skip_space(b: &[u8], mut i: usize) -> usize {
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b[i..].starts_with(b"--") || b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            match b[i + 2..].windows(2).position(|w| w == b"*/") {
                Some(p) => i += 2 + p + 2,
                None => return b.len(),
            }
        } else {
            return i;
        }
    }
}

/// 올리기 한 번의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sent {
    /// 올렸다(200).
    Uploaded,
    /// OVERWRITE = FALSE 인데 이미 있다(412).
    Skipped,
    /// 이 URL 로는 안 된다 — 새 URL 을 받으라(400).
    NewUrl,
}

/// URL 에 HTTP PUT 하나.
pub(crate) async fn send_file(
    transport: &crate::transport::Transport,
    url: &str,
    p: &Planned,
    overwrite: bool,
) -> Result<Sent> {
    let digest = STANDARD.encode(Sha256::digest(&p.bytes));
    let mut headers = vec![
        (
            "content-type".to_string(),
            "application/octet-stream".to_string(),
        ),
        ("x-goog-meta-sfc-digest".to_string(), digest),
    ];
    if !overwrite {
        headers.push(("x-goog-if-generation-match".to_string(), "0".to_string()));
    }
    let resp = transport
        .send(Method::PUT, url, None, Some(p.bytes.clone()), &headers)
        .await?;
    match resp.status {
        StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT => Ok(Sent::Uploaded),
        StatusCode::PRECONDITION_FAILED if !overwrite => Ok(Sent::Skipped),
        StatusCode::BAD_REQUEST => Ok(Sent::NewUrl),
        s => Err(crate::connection::http_error(s.as_u16(), &resp.body)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_follow_the_servers_two_characters() {
        assert!(glob_matches("*.csv", "a.csv"));
        assert!(glob_matches("a?.csv", "ab.csv"));
        assert!(!glob_matches("a?.csv", "a.csv"));
        assert!(glob_matches("*", ""));
        assert!(!glob_matches("*.csv", "a.csv.gz"));
        assert!(glob_matches("d*_*.tsv", "data_01.tsv"));
    }

    #[test]
    fn per_file_sql_replaces_only_the_local_path() {
        assert_eq!(
            per_file_sql(
                "PUT 'file:///tmp/a b.csv' @%T AUTO_COMPRESS = TRUE",
                "a b.csv.gz"
            )
            .unwrap(),
            "PUT 'file://a b.csv.gz' @%T AUTO_COMPRESS = TRUE"
        );
        assert_eq!(
            per_file_sql(
                "  /* c */ put file:///tmp/*.csv '@st/p' OVERWRITE=TRUE",
                "x.csv.gz"
            )
            .unwrap(),
            "  /* c */ put 'file://x.csv.gz' '@st/p' OVERWRITE=TRUE"
        );
        assert_eq!(
            per_file_sql("PUT 'file:///tmp/it''s.csv' @~", "it's.csv.gz").unwrap(),
            "PUT 'file://it''s.csv.gz' @~"
        );
        assert!(per_file_sql("SELECT 1", "x").is_err());
        assert!(per_file_sql("PUT 'file:///open", "x").is_err());
    }

    #[test]
    fn compression_is_detected_from_the_head_bytes_and_the_name() {
        assert_eq!(
            Compression::detect("a.csv", b"\x1f\x8b\x08"),
            Compression::Gzip
        );
        assert_eq!(Compression::detect("a.csv", b"BZh9"), Compression::Bz2);
        assert_eq!(
            Compression::detect("a", b"\x28\xb5\x2f\xfd"),
            Compression::Zstd
        );
        assert_eq!(Compression::detect("a.csv.br", b"x"), Compression::Brotli);
        assert_eq!(Compression::detect("a.csv", b"1,a\n"), Compression::None);
    }

    #[test]
    fn auto_compress_gzips_plain_files_and_renames_them() {
        let dir = std::env::temp_dir().join(format!(
            "rustflake-put-unit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir(&dir).unwrap();
        let f = dir.join("rows.csv");
        std::fs::write(&f, b"1,a\n2,b\n").unwrap();
        let d = |auto: bool, src: &str| UploadData {
            src_locations: vec![f.display().to_string()],
            auto_compress: auto,
            source_compression: Some(src.into()),
            overwrite: Some(false),
            stage_info: UploadStageInfo {
                location_type: "GCS".into(),
                presigned_url: None,
            },
            encryption_material: None,
        };
        let p = plan_file(&f, &d(true, "auto_detect")).unwrap();
        assert_eq!(
            (p.source.as_str(), p.target.as_str()),
            ("rows.csv", "rows.csv.gz")
        );
        assert_eq!(p.source_size, 8);
        assert_eq!(
            (p.source_compression, p.target_compression),
            (Compression::None, Compression::Gzip)
        );
        assert!(p.bytes.starts_with(&[0x1f, 0x8b]));
        assert!(!first_url_fits(&f.display().to_string(), &p));
        let p = plan_file(&f, &d(false, "auto_detect")).unwrap();
        assert_eq!(p.target, "rows.csv");
        assert_eq!(p.bytes, b"1,a\n2,b\n");
        assert!(first_url_fits(&f.display().to_string(), &p));
        assert!(!first_url_fits(
            &dir.join("*.csv").display().to_string(),
            &p
        ));
        assert!(matches!(
            expand_local(&dir.join("none.csv").display().to_string()),
            Err(Error::LocalFile(_))
        ));
        assert_eq!(
            expand_local(&dir.join("*.csv").display().to_string()).unwrap(),
            vec![f.clone()]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
