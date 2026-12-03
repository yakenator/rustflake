# Contributing

Thank you for helping! Issues and pull requests are welcome in English or Korean.

- **Report first.** For a bug or a Snowflake gap, open an issue with the form that fits. Include the client version,
  the auth method, the exact error (code, SQLSTATE, message) and a small SQL that reproduces it.
  **Never paste passwords, tokens, private keys or session ids** — redact them.
- **Pull requests.** Keep them small and focused, add a test, and make sure these pass:

  ```sh
  cargo fmt --all --check
  cargo clippy --all-targets -- -D warnings
  cargo test
  RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
  ```

  Integration tests against a real server are in `tests/server.rs` (ignored by default; see the file header).
- **Clean-room rule.** Write code from public standards and observed server behavior. Do not copy text or code from
  Snowflake documentation or from other drivers whose license does not allow it.
- **Licensing.** By contributing you agree that your contribution is licensed under the Apache License 2.0
  (see `LICENSE`). Please sign off your commits (`git commit -s`).

---

이슈와 PR 은 한국어로 써도 됩니다. 재현 방법을 꼭 적고, 비밀번호·토큰·개인 키·세션 id 는 붙이지 마세요. PR 은 작게,
시험과 함께 — 위의 네 검사가 통과해야 합니다. 문서·다른 드라이버의 글이나 코드를 베끼지 않습니다(클린룸).
