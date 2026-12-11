# Contributing to Autoxide

Rules for everyone, short form: [`AGENTS.md`](../AGENTS.md) (point your AI agent at it); full internal rules:
[`CLAUDE.md`](../CLAUDE.md); decisions in force: [`docs/DECISIONS.md`](../docs/DECISIONS.md). Everyone follows the
[code of conduct](CODE_OF_CONDUCT.md).

## Before you start

- **Bug**: open an issue with the version, the database (SQLite or PostgreSQL) and steps to reproduce.
- **Security problem**: no issue; follow [`SECURITY.md`](SECURITY.md).
- **Feature**: open an issue first describing the problem. Maintainers decide the order of work, and the core stays
  domain-neutral: business modules (orders, stock, patients) are not accepted here; write them in your own repository
  ([`docs/MODULE_ECOSYSTEM.md`](../docs/MODULE_ECOSYSTEM.md)).
- **Where to start**: labels `good first issue` and `help wanted`; all labels in
  [`GOVERNANCE.md`](GOVERNANCE.md#issue-and-pull-request-labels). Comment on the issue before you start, so two people
  do not do the same work.

## Set up your machine

| Where                         | How                                                                                                 |
| ----------------------------- | --------------------------------------------------------------------------------------------------- |
| Your own machine              | Requirements in [`docs/BUILD-FROM-SOURCE.md`](../docs/BUILD-FROM-SOURCE.md#requirements); `gitleaks` optional (the gate runs it in Docker otherwise) |
| Fresh Linux x86_64 (cloud)    | `scripts/cloud-setup.sh`: pinned toolchain, `cargo-deny`, `gitleaks`, `cargo-nextest` from prebuilt releases with pinned SHA-256; safe to rerun |
| Codespace / VS Code dev container | Open the repository ("Reopen in Container"); see below                                          |

Then `cargo xtask doctor` (read-only: missing tools with install commands, Rust version vs `rust-toolchain.toml`,
`TEST_DATABASE_URL` reachable, free disk), and:

```bash
git clone https://github.com/thuongtamduy/autoxide.git autoxide && cd autoxide
git config core.hooksPath .githooks   # formatting + secret scan before each commit
cargo test --workspace
```

**Dev container** (`.devcontainer/`): a Rust workspace (with Node for the TypeScript SDK) plus `postgres:16-alpine`
(the lowest supported PostgreSQL). First start runs `scripts/cloud-setup.sh --warm` (installs the pinned toolchain and
gate tools, including `cargo-semver-checks`; versions are pinned only there) and `cargo xtask doctor`, taking a few
minutes. Use at least 4 CPUs and 8 GB of memory. Port 8080 is forwarded (`cargo run -p autoxide -- demo`).
PostgreSQL is at `127.0.0.1:5432`, user `postgres`, password `autoxide` (this container only); `GATE_POSTGRES_URL`
is set, so `./gate.sh` covers both databases without Docker. One test on PostgreSQL:
`TEST_DATABASE_URL=postgres://postgres:autoxide@127.0.0.1:5432/postgres cargo test -p <crate> <name>`.
`cloud-setup.sh` supports Linux x86_64 only; on another architecture install the tools by hand.

## The gate

The gate is the definition of "done". When it is red, fix the code: never loosen the gate, turn off a lint or skip a
test.

| Command             | When                   | Runs                                                                                     |
| ------------------- | ---------------------- | ---------------------------------------------------------------------------------------- |
| `./gate.sh --quick` | Before each commit     | Formatting, lints, boundary checks, dependencies, secrets; tests of changed crates and their dependents, SQLite only, no Docker (a minute or two) |
| `./gate.sh`         | Before a release       | All of the above, every test on **SQLite and PostgreSQL** (throwaway Docker containers)  |

- A pull request can merge when the `ci-ok` check (sum of every CI job) is green; CI runs PostgreSQL.
- Every REST endpoint and MCP tool needs a test that calls it successfully. CI checks this after the full test run
  (pushes to `main`, tags). Locally: `cargo xtask coverage-api --run --check` (about one `cargo xtask test-all`).
- A change touching only files in [`scripts/rust-free-paths.txt`](../scripts/rust-free-paths.txt) (docs, TypeScript
  SDK, changelog fragments, decisions): `--quick` skips Clippy, `cargo fmt`, `cargo xtask api-diff` and `cargo deny`
  (still runs `cargo xtask check`, the SDK checks and the secret scan, and prints what it skipped); on a pull request
  CI skips the Rust build and tests (jobs still report success). `--quick` compares with `origin/develop`
  (`origin/main` when absent; `GATE_BASE` overrides). A file Rust reads (`include_str!`, or a test reading it at run
  time, listed in `xtask/src/affected/readers.rs`) can never be in that list: `cargo xtask check` blocks it.

## Rules

[`AGENTS.md`](../AGENTS.md#rules-that-decide-most-reviews) lists them (both databases, module boundaries, logic in
services, stable error codes, tests, no `unsafe`/`unwrap`, no secrets, English docs). Points contributors miss most:

- An error `code` is a contract with clients: changing it is a breaking change. Each new code needs a Vietnamese
  translation in the crate's `locales/vi.json`.
- After changing the API or a setting, run `cargo xtask regen` (`docs/openapi.json`, `docs/mcp-tools.json`,
  `.env.example`, the SDKs). The local gate checks with `cargo xtask regen --check`; on CI the sync tests check.
- In `0.x`, breaking changes are allowed in place ([`docs/COMPATIBILITY.md`](../docs/COMPATIBILITY.md#versions-0x)):
  list them in a `changelog.d/<name>.changed.md` or `.removed.md` fragment. From `1.x`, never break an existing
  `/api/v1` endpoint; add a new one and deprecate the old.

## Commits and pull requests

- One change per pull request.
- Anything users would notice: a fragment in [`changelog.d/`](../changelog.d/README.md), never an edit to `CHANGELOG.md`.
- In the pull request say what changed, why, and that `./gate.sh --quick` is green.

### Commit messages

A light form of [Conventional Commits](https://www.conventionalcommits.org):

```text
<type>(<scope>): <imperative summary, at most 72 characters>

<optional body: why, what you considered, what it does not do>

Signed-off-by: Your Name <you@example.com>
```

- `type`: `feat`, `fix`, `docs`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`. `scope` (optional): a
  module or crate (`auth`, `kernel`).
- Breaking change: `!` after the scope (`feat(kernel)!: …`), explained in the body; the stable contract tier follows
  [`docs/COMPATIBILITY.md`](../docs/COMPATIBILITY.md).
- English or Vietnamese. The pull request title becomes the squash-merge subject, so it follows the same form.

### Sign your commits (DCO)

Autoxide uses the [Developer Certificate of Origin](../docs/DCO) instead of a contributor license agreement. A
`Signed-off-by` line certifies that you wrote the change or have the right to submit it under the project license.

```bash
git commit -s -m "fix(notes): reject empty titles"
git rebase --signoff origin/main   # sign commits already made, then push --force-with-lease
```

- The `DCO sign-off` CI job fails when a pull request commit lacks `Signed-off-by`. Merge commits are not checked
  (prefer rebasing over merging `main` into your branch). Nothing is checked when the target branch has no
  `.github/CODEOWNERS` (e.g. a `release/X.Y` cut from an old tag).
- Exempt: pull requests opened by a maintainer (a login in `.github/CODEOWNERS` on the target branch, not in the pull
  request; GitHub authenticates the login), including commits by their agent sessions: maintainers are the licensors
  and answer for what they submit.

### Contributions written with AI assistance

Welcome (Autoxide itself is built with AI agents). A person stays accountable:

- **Say so**: name the tool and what it did in the pull request; add a trailer such as `Assisted-by: <tool or model>`
  when it wrote a substantial part.
- **You are responsible**: the `Signed-off-by` is yours. You read every line, can explain it in review, and ran
  `./gate.sh --quick` yourself.
- **Check what the tool made up**: every dependency, function and API exists in the pinned version (see the
  `check-library-api` skill). Never paste secrets, personal data or customer data into a tool.
- **Defend what you send**: unreviewed bulk output, many unrelated changes in one pull request, or review replies
  that are pasted tool output may be closed without detailed review.
- **Licensing**: do not submit output you know copies code under an incompatible license.

## License of your contribution

Autoxide is licensed under either of the Apache License, Version 2.0 or the MIT license,
at the user's option. Unless you explicitly state otherwise, any contribution you
intentionally submit for inclusion in Autoxide, as defined in the Apache-2.0 license, is
dual licensed as above, without any additional terms or conditions.
