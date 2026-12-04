# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [0.2.0] — 2026-12-05

### Added

- `VECTOR(INT, n)` and `VECTOR(FLOAT, n)` results decode to `Value::Variant` holding a JSON array of numbers — integers
  for INT, and for FLOAT the value of each element's shortest 32-bit text (so `0.1` stays `0.1` and a whole `4` is
  `4.0`). JSON cells and Arrow `FixedSizeList<Int32 | Float32>` give the same value. A vector whose length differs from
  the column's dimension, or whose elements do not fit the element type, is refused with `Error::Protocol` instead of
  being cut or padded.
- `DECFLOAT` results decode to `Value::Text` with the exact decimal text (`0.3`, `-12.5`, `1E+200`). The Arrow form
  (`Struct{exponent, significand}`) is now read; in 0.1 it failed with "unexpected Arrow type".
- `Column` gains `ext_type_name` (`GEOGRAPHY`, `GEOMETRY`, `FILE` — tells a GeoJSON GEOGRAPHY column from a plain
  OBJECT, a WKB one from BINARY), `vector_dimension` and `vector_element`.
- `Column::new(name, type_name)`.
- README: a data type table (English and Korean), including UUID, IPADDRESS, GEOGRAPHY and GEOMETRY, which 0.1 already
  read as text, JSON or binary.
- Ignored integration tests for these types in `tests/server.rs`.

### Changed (breaking)

- `Column` is `#[non_exhaustive]` and has three new public fields. Code that built a `Column` with a struct literal
  no longer compiles. Use `Column::new` and set the fields you need:

  ```rust
  // 0.1
  let c = Column { name: "ID".into(), type_name: "fixed".into(), precision: Some(38), scale: Some(0),
                   length: None, nullable: false };
  // 0.2
  let mut c = Column::new("ID", "fixed");
  c.precision = Some(38);
  c.scale = Some(0);
  c.nullable = false;
  ```

  Reading the fields, and destructuring with `Column { name, type_name, .. }`, work as before.
- `Value` is `#[non_exhaustive]`. A `match` on `Value` needs a `_ =>` arm.
- VECTOR columns used to arrive as `Value::Text("[1,-2,3]")`; they now arrive as `Value::Variant`.

## [0.1.0] — 2026-12-03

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
