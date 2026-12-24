# Security Policy

## Supported Versions

Security fixes are provided for the latest release of `zgndia/glazefork`.

| Version | Supported |
| --- | --- |
| Latest release | Yes |
| Older releases | No |

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through GitHub Security Advisories:

- https://github.com/zgndia/glazefork/security/advisories/new

Include reproduction steps, affected version, and impact if known.

## Scope

- **Fork-specific code** (animations, native Direct2D borders, `grab_and_move`, `include:` config merging, cloak journal, urgency tracking, release packaging): report in this repository.
- **Inherited upstream code**: vulnerabilities originating in upstream [`glzr-io/glazewm`](https://github.com/glzr-io/glazewm) should also be reported upstream.

## Verifying Releases

Release binaries are currently unsigned. Always verify downloads against:

1. The `SHA256SUMS.txt` file attached to the release.
2. GitHub build provenance attestations (`gh attestation verify <file> --repo zgndia/glazefork`).
