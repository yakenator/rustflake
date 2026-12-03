# Security policy

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Email **contact@yakenator.io** with:

- what is affected (client version, platform),
- how to reproduce it, and
- the impact you expect.

Do not include real passwords, tokens or private keys; use throwaway values. We aim to acknowledge reports within
three business days and will agree on a disclosure date with you.

## Supported versions

Only the latest release receives security fixes while the project is at 0.x.

## Notes for users

- Certificate verification is always on; there is no switch to turn it off. Use `Config::add_root_certificate_pem`
  for private CAs.
- `Secret` values (passwords, private keys, passphrases) are never printed by `Debug`. Keep them out of command-line
  arguments and logs.
- Key-pair signing uses the `rsa` crate (through `jsonwebtoken`). That crate has a published timing side-channel
  advisory (RUSTSEC-2023-0071) without a fixed release; it concerns an attacker who can measure many private-key
  operations precisely. The client signs one short-lived JWT per login on your own machine.

---

보안 문제는 공개 이슈 대신 **contact@yakenator.io** 로 알려 주세요(재현 방법·영향, 실제 비밀번호·토큰·키는 빼고).
