# OpenSSF badges: Scorecard and Best Practices

## Scorecard (automatic)

[`.github/workflows/scorecard.yml`](../.github/workflows/scorecard.yml) runs [Scorecard](https://scorecard.dev) weekly
and on every push to `main`, publishes the result and uploads it to the Security tab. Badge, once the first run has
published:

```markdown
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/OWNER/REPO/badge)](https://scorecard.dev/viewer/?uri=github.com/OWNER/REPO)
```

Biggest score gain needs repository settings a workflow cannot change — **Settings → Branches** (protection or ruleset
on `main`): require pull requests, the `gate (…)` status checks, one approving review, **review from code owners**
(`.github/`, `scripts/`), block force pushes.

## Best Practices badge (questionnaire)

1. Sign in at [bestpractices.dev](https://www.bestpractices.dev) with a maintainer's GitHub account; add the repository.
2. Answer with evidence links. Mark "met" only what is true; unmet criteria (e.g. second reviewer for gold) stay unmet.

   | Criterion | Evidence |
   | --- | --- |
   | Website, description | `README.md` |
   | How to contribute | `.github/CONTRIBUTING.md`, `.github/GOVERNANCE.md` |
   | FLOSS license | `LICENSE-MIT`, `LICENSE-APACHE` |
   | Documentation | `docs/`, `docs/openapi.json` |
   | HTTPS, public source | GitHub, GitHub Pages |
   | Unique versions, release notes | SemVer tags, `CHANGELOG.md` |
   | Bug reporting | `.github/ISSUE_TEMPLATE/`, `.github/SUPPORT.md` |
   | Vulnerability reporting | `.github/SECURITY.md` |
   | Build system | `cargo build`; reproducible build in `docs/COMPATIBILITY.md` |
   | Automated tests | `./gate.sh`, `.github/workflows/ci.yml` |
   | New functionality has tests | `.github/CONTRIBUTING.md`, review |
   | Linters | Clippy, `cargo xtask check`, zizmor, actionlint |
   | Static analysis | CodeQL (`codeql.yml`), Clippy |
   | Dynamic analysis, fuzzing | `fuzz/`, `.github/workflows/fuzz.yml` |
   | Known vulnerabilities fixed | `cargo deny` in CI, nightly `audit.yml`, Dependabot |
   | No secrets in git | gitleaks in CI |
   | Signed releases, provenance | Release workflow, [`VERIFYING.md`](VERIFYING.md) |
   | Reproducible builds (gold) | `docs/COMPATIBILITY.md`, "Reproducible builds" |
   | Two-person review (gold) | Branch protection; needs a second maintainer |

3. Put the badge snippet it gives (with the numeric project id) in the README.

## Who does what

| Step | Who |
| --- | --- |
| Scorecard and CodeQL workflows | Done in the repository |
| Branch protection on `main`, private vulnerability reporting | Project owner (repo settings) |
| Best Practices entry and answers | Project owner (web) |
| Both badges in the README | Any contributor, after the above |
