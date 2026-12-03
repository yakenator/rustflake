# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [0.1.0] — unreleased

First public release.

### Added

- Async (tokio) connections over HTTPS (rustls, certificate verification always on) or explicit plain HTTP.
- Password login and key-pair login (RS256 JWT) with RSA keys in PKCS#8, encrypted PKCS#8 (PBES2 with PBKDF2 or
  scrypt and AES-CBC) or PKCS#1 form.
- Queries with positional and named binds; JSON and Arrow results decoded to typed values; raw Arrow batches through
  `Connection::query_arrow`.
- Result chunks downloaded in parallel (order kept); gzip-compressed chunks are unpacked.
- Transactions, automatic session-token renewal, optional heartbeat, logout on `close`.
- `PUT` of local files to YakLake stages with automatic gzip, glob patterns and `OVERWRITE`.
- `ResultFormat::ServerDefault` (the default for `*.snowflakecomputing.com` hosts) sends no YakLake-specific
  result-format parameter.

### Known limitations

- Snowflake support is beta: the client speaks the same protocol, but the maintainers have not tested it against
  Snowflake.
- No `GET`, asynchronous queries, multi-statement requests, OAuth, SSO or MFA yet.
- `PUT` to stages that need client-side encryption is refused before anything is uploaded.
