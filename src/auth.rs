//! 키 쌍 로그인의 JWT. 근거는 공개 표준(RFC 7519 JWT, RFC 7518 의 RS256)과 YakLake 서버가 검증하는 모양이다:
//!
//! - 헤더 `alg = RS256`
//! - `sub = <ACCOUNT>.<USER>`, `iss = <sub>.SHA256:<지문>` — 지문 = SHA-256(공개 키 SPKI DER) 의 표준 base64
//! - `iat` = 지금(초), `exp = iat + 수명`(상한 3600초)
//!
//! 계정 칸은 첫 `.` 앞부분의 대문자, 사용자는 대문자로 보낸다(서버는 대소문자를 가리지 않는다).
//!
//! 읽는 개인 키: PKCS#8 PEM(`BEGIN PRIVATE KEY`), 암호 걸린 PKCS#8 PEM(`BEGIN ENCRYPTED PRIVATE KEY` — PBES2:
//! PBKDF2 또는 scrypt + AES-CBC, 암호는 [`crate::Config::private_key_passphrase`]), PKCS#1 PEM(`BEGIN RSA PRIVATE KEY`,
//! 암호 없는 것만).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey, LineEnding};
use rsa::RsaPrivateKey;
use sha2::{Digest, Sha256};

use crate::{Error, Result};

/// 읽은 개인 키: 서명 키와 공개 키 지문.
pub(crate) struct KeyPair {
    encoding: jsonwebtoken::EncodingKey,
    /// `SHA256:<base64>`.
    pub fingerprint: String,
}

/// PEM 블록 하나의 본문(base64)을 바이트로.
fn pem_body(pem: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin)? + begin.len();
    let stop = pem[start..].find(&end)? + start;
    let body: String = pem[start..stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    STANDARD.decode(body.as_bytes()).ok()
}

/// PEM 글 → RSA 개인 키. 암호 걸린 PKCS#8 이면 `passphrase` 로 푼다.
fn decode_rsa_key(pem: &str, passphrase: Option<&str>) -> Result<RsaPrivateKey> {
    if pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        let pass = passphrase.filter(|p| !p.is_empty()).ok_or_else(|| {
            Error::Config(
                "the private key is encrypted ('BEGIN ENCRYPTED PRIVATE KEY'); give its passphrase with Config::private_key_passphrase".into(),
            )
        })?;
        let der = pem_body(pem, "ENCRYPTED PRIVATE KEY").ok_or_else(|| {
            Error::Config("the encrypted private key is not a valid PEM block".into())
        })?;
        return RsaPrivateKey::from_pkcs8_encrypted_der(&der, pass.as_bytes()).map_err(|e| {
            Error::Config(format!(
                "the encrypted private key could not be decrypted (wrong passphrase, or a cipher other than PBES2 with AES-CBC): {e}"
            ))
        });
    }
    if pem.contains("BEGIN RSA PRIVATE KEY") {
        // 옛 OpenSSL 꼴의 암호 걸린 PKCS#1(`Proc-Type: 4,ENCRYPTED`)은 안전하지 않은 키 유도(MD5)라 받지 않는다.
        if pem.contains("ENCRYPTED") {
            return Err(Error::Config(
                "encrypted PKCS#1 keys ('Proc-Type: 4,ENCRYPTED') are not supported; convert the key to encrypted PKCS#8 (openssl pkcs8 -topk8 -v2 aes-256-cbc)".into(),
            ));
        }
        let der = pem_body(pem, "RSA PRIVATE KEY").ok_or_else(|| {
            Error::Config("the PKCS#1 private key is not a valid PEM block".into())
        })?;
        return RsaPrivateKey::from_pkcs1_der(&der)
            .map_err(|e| Error::Config(format!("the private key is not an RSA PKCS#1 key: {e}")));
    }
    let der = pem_body(pem, "PRIVATE KEY").ok_or_else(|| {
        Error::Config(
            "the private key is not a PEM block ('BEGIN PRIVATE KEY', 'BEGIN ENCRYPTED PRIVATE KEY' or 'BEGIN RSA PRIVATE KEY')".into(),
        )
    })?;
    RsaPrivateKey::from_pkcs8_der(&der)
        .map_err(|e| Error::Config(format!("the private key is not an RSA PKCS#8 key: {e}")))
}

/// RSA 개인 키(PEM)를 읽는다. 서명 키는 푼 키를 PKCS#8 PEM 으로 다시 써서 만든다(암호·꼴과 상관없이 같은 길).
pub(crate) fn load_rsa_key(pem: &str, passphrase: Option<&str>) -> Result<KeyPair> {
    let key = decode_rsa_key(pem, passphrase)?;
    let spki = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|e| Error::Config(format!("public key could not be encoded: {e}")))?;
    let fingerprint = format!(
        "SHA256:{}",
        STANDARD.encode(Sha256::digest(spki.as_bytes()))
    );
    let plain = key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|e| Error::Config(format!("private key could not be re-encoded: {e}")))?;
    let encoding = jsonwebtoken::EncodingKey::from_rsa_pem(plain.as_bytes())
        .map_err(|e| Error::Config(format!("private key could not be loaded for signing: {e}")))?;
    Ok(KeyPair {
        encoding,
        fingerprint,
    })
}

/// 계정 이름의 JWT 꼴: 첫 `.` 앞부분 대문자.
fn account_part(account: &str) -> String {
    account
        .trim()
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
}

/// 서명한 JWT.
pub(crate) fn make_jwt(
    key: &KeyPair,
    account: &str,
    user: &str,
    lifetime: Duration,
) -> Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Config("system clock is before 1970".into()))?
        .as_secs();
    make_jwt_at(key, account, user, lifetime, now)
}

pub(crate) fn make_jwt_at(
    key: &KeyPair,
    account: &str,
    user: &str,
    lifetime: Duration,
    now: u64,
) -> Result<String> {
    let life = lifetime.as_secs().clamp(1, 3600);
    let sub = format!(
        "{}.{}",
        account_part(account),
        user.trim().to_ascii_uppercase()
    );
    let claims = serde_json::json!({
        "iss": format!("{sub}.{}", key.fingerprint),
        "sub": sub,
        "iat": now,
        "exp": now + life,
    });
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
        &claims,
        &key.encoding,
    )
    .map_err(|e| Error::Config(format!("JWT could not be signed: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    // 시험 전용 버림 키(어디에도 등록되지 않음, 비밀 아님). 비밀 검사 도구가 오탐하지 않게 머리줄 없이 두고 여기서 감싼다.
    const TEST_RSA_PKCS8: &str = include_str!("../tests/fixtures/rsa_pkcs8.b64");
    const TEST_RSA_SPKI: &str = include_str!("../tests/fixtures/rsa_spki.b64");
    // 같은 키를 PKCS#1 로, 그리고 PBES2(PBKDF2-HMAC-SHA256 + AES-256-CBC)로 암호를 건 PKCS#8 로 쓴 것.
    const TEST_RSA_PKCS1: &str = include_str!("../tests/fixtures/rsa_pkcs1.b64");
    const TEST_RSA_PKCS8_ENCRYPTED: &str =
        include_str!("../tests/fixtures/rsa_pkcs8_encrypted.b64");
    const TEST_PASSPHRASE: &str = "rustflake-test-only";

    fn wrap(body: &str, label: &str) -> String {
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            body.trim()
        )
    }

    fn spki_fingerprint() -> String {
        let spki = STANDARD
            .decode(
                TEST_RSA_SPKI
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>(),
            )
            .unwrap();
        format!("SHA256:{}", STANDARD.encode(Sha256::digest(&spki)))
    }

    #[test]
    fn jwt_has_the_claims_the_server_checks() {
        let pem = wrap(TEST_RSA_PKCS8, concat!("PRIVATE", " KEY"));
        let key = load_rsa_key(&pem, None).unwrap();
        // 지문 = SHA-256(SPKI DER) — 공개 키 파일에서 따로 계산한 값과 같아야 한다.
        assert_eq!(key.fingerprint, spki_fingerprint());
        let jwt = make_jwt_at(
            &key,
            "acme_dev.kr1",
            "tester",
            Duration::from_secs(60),
            1_800_000_000,
        )
        .unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header["alg"], "RS256");
        let claims: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["sub"], "ACME_DEV.TESTER");
        assert_eq!(
            claims["iss"],
            format!("ACME_DEV.TESTER.{}", key.fingerprint)
        );
        assert_eq!(claims["iat"], 1_800_000_000u64);
        assert_eq!(claims["exp"], 1_800_000_060u64);
        // 수명은 상한(1시간) 안으로 자른다.
        let long = make_jwt_at(&key, "a", "u", Duration::from_secs(99_999), 10).unwrap();
        let c: serde_json::Value = serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(long.split('.').nth(1).unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(c["exp"], 3610u64);
    }

    #[test]
    fn jwt_signature_verifies_with_the_public_key() {
        // 서명이 공개 키로 검증되는지(RS256) — 서버가 하는 검증과 같은 일을 jsonwebtoken 으로 한다.
        let key = load_rsa_key(&wrap(TEST_RSA_PKCS8, concat!("PRIVATE", " KEY")), None).unwrap();
        let jwt = make_jwt(&key, "acme", "tester", Duration::from_secs(60)).unwrap();
        let public = wrap(TEST_RSA_SPKI, "PUBLIC KEY");
        let decoding = jsonwebtoken::DecodingKey::from_rsa_pem(public.as_bytes()).unwrap();
        let mut v = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
        v.set_required_spec_claims(&["exp", "sub", "iss"]);
        let data = jsonwebtoken::decode::<serde_json::Value>(&jwt, &decoding, &v).unwrap();
        assert_eq!(data.claims["sub"], "ACME.TESTER");
    }

    #[test]
    fn encrypted_and_pkcs1_keys_give_the_same_fingerprint() {
        let want = spki_fingerprint();
        let enc = wrap(
            TEST_RSA_PKCS8_ENCRYPTED,
            concat!("ENCRYPTED PRIVATE", " KEY"),
        );
        let k = load_rsa_key(&enc, Some(TEST_PASSPHRASE)).unwrap();
        assert_eq!(k.fingerprint, want);
        // 푼 키로도 서명할 수 있다.
        make_jwt(&k, "acme", "tester", Duration::from_secs(60)).unwrap();
        let p1 = wrap(TEST_RSA_PKCS1, concat!("RSA PRIVATE", " KEY"));
        assert_eq!(load_rsa_key(&p1, None).unwrap().fingerprint, want);
        // 암호가 있어도 암호 없는 키는 그대로 읽는다(설정에 늘 암호를 두는 앱).
        let plain = wrap(TEST_RSA_PKCS8, concat!("PRIVATE", " KEY"));
        assert_eq!(
            load_rsa_key(&plain, Some("ignored")).unwrap().fingerprint,
            want
        );
    }

    #[test]
    fn bad_keys_and_passphrases_are_refused_before_sending() {
        let enc = wrap(
            TEST_RSA_PKCS8_ENCRYPTED,
            concat!("ENCRYPTED PRIVATE", " KEY"),
        );
        let legacy = format!(
            "-----BEGIN {}-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,00\n\nAAAA\n-----END {}-----\n",
            concat!("RSA PRIVATE", " KEY"),
            concat!("RSA PRIVATE", " KEY")
        );
        for (pem, pass, want) in [
            (enc.clone(), None, "passphrase"),
            (enc.clone(), Some(""), "passphrase"),
            (enc, Some("wrong-passphrase"), "could not be decrypted"),
            (legacy, None, "encrypted PKCS#1"),
            (wrap("AAAA", concat!("PRIVATE", " KEY")), None, "PKCS#8"),
            ("not a key".to_string(), None, "PEM block"),
        ] {
            let Err(Error::Config(m)) = load_rsa_key(&pem, pass) else {
                panic!("must be refused: {want}")
            };
            assert!(m.contains(want), "{want}: {m}");
            // 암호는 오류 글에 나오지 않는다.
            assert!(!m.contains("wrong-passphrase"), "{m}");
        }
    }
}
