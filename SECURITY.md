# Security policy

## Supported versions

Only the latest release receives security fixes:

| Version | Supported |
| --- | --- |
| 1.0.x | ✅ |
| < 1.0.0 | ❌ |

## Reporting a vulnerability

Please **do not** open a public issue for security problems.

Use GitHub's private vulnerability reporting:
[Report a vulnerability](https://github.com/fluent-editor/fluent-editor/security/advisories/new).

If private reporting is unavailable for this repository, open a
public issue containing *no details* beyond "security report" and we
will arrange a private channel.

Please include, as far as you know:

- the Fluent Editor version and your operating system;
- what the problem is and what an attacker could achieve with it;
- steps to reproduce or a proof of concept (a crafted `.ftl` catalog
  or repository layout is often enough).

We aim to acknowledge reports within a few business days and to
publish a fix with release notes once the issue is resolved.
Credit is given in the release notes unless you prefer to stay
anonymous.

## Scope notes

Areas maintainers particularly care about:

- `.ftl` catalogs and remote GitHub content are untrusted input:
  parsing must not panic, read outside the project folder, or follow
  symlinks out of the requested tree.
- GitHub tokens are secrets: they must only ever live in the
  environment variable, the OS keychain, or the running session —
  never in project files, logs, commits, or pull requests.
- Saves must stay atomic and conflict-checked, and must never
  silently overwrite files changed on disk since they were opened.

Vulnerabilities in your operating system, in GitHub itself, or in a
system library that Fluent Editor merely uses should be reported to
that vendor. Using an overly privileged GitHub token (broader than
the Contents and Pull requests permissions for the selected
repositories) is a configuration issue, not a vulnerability in
Fluent Editor — but tell us anyway if the app ever asks for more
than it needs.
