# Security policy

Community project, small team: every period below is a target, **not a service-level agreement** (no paid support,
no guaranteed response time).

## Supported versions

- **`0.x`:** security fixes go into the latest release only; older `0.x` releases are not patched.
- **From `1.x`:** long-term support per major version:

| Version                                        | Fixes                                   |
| ---------------------------------------------- | --------------------------------------- |
| Latest minor of the current major (`1.5.x`)    | Every bug and security fix              |
| Previous minor (`1.4.x`)                       | Security fixes for 3 months after the next minor (`1.5.0`) |
| Last minor of the previous major (after `2.0`) | Security fixes for 6 months after the new major |
| Older releases (and `0.x` once `1.x` is out)   | None                                    |

Fixes ship as patch releases (`1.5.2` → `1.5.3`) that change nothing else, so they are safe to install at once
([what a patch may contain](../docs/COMPATIBILITY.md#semantic-versioning)). How a fix reaches an older supported
line: [backporting](../docs/COMPATIBILITY.md#support). Every release is in `CHANGELOG.md`. Update to the latest
release of your line before reporting, and name the version you tested.

## Security reviews

- November 2026: whole code base, an **internal review with AI assistance, not an independent third-party audit**.
  Findings were fixed; the report is not kept in the repository.
- Threat model (trust boundaries, controls, open items, focus for outside testers):
  [`docs/THREAT_MODEL.md`](../docs/THREAT_MODEL.md).

## Reporting a vulnerability

**Never in a public issue, pull request or discussion.** Use the repository's **Security** tab → **Report a
vulnerability** (GitHub private vulnerability reporting); only maintainers see it.

Include:

- version (or commit) and database (SQLite or PostgreSQL) tested;
- relevant configuration, secrets removed;
- steps or requests that reproduce it, and what an attacker gains;
- whether and when you plan to publish.

Test only your own installation. Do not access, change or delete data that is not yours; no load tests against
servers you do not operate.

## What to expect

| Step                                      | Target                                                   |
| ----------------------------------------- | -------------------------------------------------------- |
| Receipt confirmed                         | within 7 days                                            |
| Accepted or not, with the reason          | within 14 days                                           |
| Fixed release for an accepted report      | as soon as possible, by severity                         |
| Public advisory                           | with the fixed release, at most 90 days after the report |

Reporters are credited in the advisory and the changelog unless they decline. No bug bounty.

## Disclosure policy

Coordinated disclosure:

- The fix is made in the advisory's private fork; you are invited if you want.
- A CVE is requested from GitHub for accepted reports that affect a released version.
- Advisory, CVE and fixed release are published together; the changelog entry is under **Security**.
- No fix after 90 days: the advisory is published anyway with known workarounds, unless a later date is agreed with
  you (for example when the fix needs a dependency change).
- Already exploited or already public: published as soon as a fix or workaround is ready, without waiting.
- Fixes for supported older lines are released at the same time when possible.
- Do not publish details before the advisory. If we seem unresponsive, say so in the private report before going
  public.

## How we handle a report

So reporters know what happens and a second maintainer can take over:

1. **Receive.** Arrives as a private advisory draft; one maintainer owns it and confirms receipt within 7 days. Nothing
   about it goes into a public issue, pull request, commit message or chat.
2. **Assess.** Reproduce on the latest release, on SQLite and PostgreSQL where they can differ. Decide whether it is a
   vulnerability ([not a vulnerability](#what-is-not-a-vulnerability)), which supported lines are affected, and the
   severity as a [CVSS v4.0](https://www.first.org/cvss/v4.0/) vector with a short reason. Tell the reporter within
   14 days.
3. **Fix.** In the advisory's private fork, with a test that fails without the fix. Kernel, security, money or tax
   changes get an independent review before merge. Keep it small; no mention of the problem in commit messages before
   the release.
4. **Release.** Patch release of the current line and every supported older line
   ([backporting](../docs/COMPATIBILITY.md#support)); changelog under **Security**. Critical / high: immediately, out
   of schedule; medium / low: next patch release or sooner.
5. **Publish.** With the release: advisory with affected and fixed versions, severity, plain impact, workarounds,
   reporter credit (unless declined); request the CVE in the same advisory ("Request CVE ID") for accepted reports
   affecting a released version.
6. **Learn.** Search for the same mistake elsewhere, add a gate rule or test against it, fix misleading runbook or
   documentation. Personal data exposed: operators' duties are in
   [`docs/RUNBOOK.md`](../docs/RUNBOOK.md#personal-data-breaches).

## Verifying a release

A release is a git tag `vX.Y.Z` of this repository plus its notes; the project publishes no image, binary or package,
and tags are not signed. Clone over HTTPS from `https://github.com/thuongtamduy/autoxide.git`, build the tag, and pin the
commit it names (`git rev-parse vX.Y.Z^{commit}`) if a later build must be the same source. An Autoxide image, binary or
package offered elsewhere is not from this project.

## What is not a vulnerability

- **Misconfigurations the documentation warns about** (the server logs a warning for each): `/metrics` exposed after
  turning on `AUTOXIDE_HTTP_METRICS`; `AUTOXIDE_HTTP_CORS_ORIGINS=*`; rate limiting set to `0`;
  `AUTOXIDE_HTTP_CLIENT_IP_HEADER` without a proxy in front; `AUTOXIDE_AUTH_TOKEN_SECRET` unset, or
  `AUTOXIDE_SECRET_KEY` unset on a development server (production and `multi` mode refuse to start without it).
- **Volumetric denial of service.** A *single* small request that costs far more memory, CPU or disk than it should
  is a report.
- **Automated scanner output** without a reproducible impact (missing headers on JSON responses, version strings).
- **Dependency vulnerabilities Autoxide cannot reach.** `cargo deny` checks every release against RustSec; a path that
  does reach the vulnerable code *is* a report.
- **User interfaces and other clients:** separate repositories; Autoxide only serves an API.
- **Administrators doing what administrators may do** (for example reading user data).
