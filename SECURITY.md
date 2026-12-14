# Security Policy

## Supported versions

Only the latest release receives security fixes. CrabCache is pre-1.0 and not yet recommended for critical production use.

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub: open the [Security tab](https://github.com/RogerFelipeNsk/crabcache/security) and choose **Report a vulnerability**. Do not open a public issue.

Include the affected version or commit, the configuration (flags or environment variables), and a minimal reproduction, for example a `redis-cli` session or a short client script.

You can expect an acknowledgement within 7 days. Fixed issues are credited in the release notes unless you prefer otherwise.

## Scope

In scope: the server (RESP parsing, authentication and ACLs, TLS, persistence and replication formats, Lua sandboxing, the metrics endpoint) and the official Docker image.

Note that CrabCache listens on `127.0.0.1` by default. Exposing it on other interfaces without `--requirepass`/ACLs or a firewall is a deployment issue, not a vulnerability.
