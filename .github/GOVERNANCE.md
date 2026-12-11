# Governance

## Roles

| Role         | Who / what                                                                                                    |
| ------------ | ------------------------------------------------------------------------------------------------------------- |
| User         | Uses Autoxide, reports problems. No permission needed                                                         |
| Contributor  | Sends pull requests, docs, reviews or module ideas ([`CONTRIBUTING.md`](CONTRIBUTING.md))                     |
| Maintainer   | Reviews and merges, cuts releases, runs the security process, keeps the project on its roadmap. Listed by GitHub login in [`CODEOWNERS`](CODEOWNERS) (the login also exempts their pull requests from the DCO check) |
| Project owner | The first maintainer; final say on direction and on items marked "owner's decision"                          |

- **Becoming a maintainer**: a sustained record of good changes and reviews, proposed by a maintainer, no maintainer
  objecting within seven days.
- **Emeritus**: a maintainer inactive for six months; may return by asking.

## How decisions are made

1. **Everyday changes** (bug fixes, small features within the roadmap, docs): one maintainer's approval and green CI.
   Authors do not approve their own change.
2. **Stable contract tier** (public API of kernel, testkit, a module's `api`; REST/MCP contract; settings; migrations)
   and security, money or tax code: an independent review by a second person, following
   [`docs/COMPATIBILITY.md`](../docs/COMPATIBILITY.md).
3. **Significant changes** (new core capability, convention change, library swap, anything expensive to undo): an RFC
   (below) before code.
4. **Lazy consensus**: a proposal stands when no maintainer objects within the review window (seven days for an RFC).
   Unresolved disagreement: the project owner decides and records the reason.
5. Long-lived decisions in force are in [`docs/DECISIONS.md`](../docs/DECISIONS.md), by topic, changed in place by a
   reviewed pull request, never reversed silently.

## Proposing a change: the RFC process

**Needs an RFC**: a new core capability; a change of the public contract (kernel, testkit, a module's `api`,
REST/MCP, settings); a convention change or library swap; a change expensive to undo (data model, migrations, wire
format); a change in how modules plug in. **No RFC**: bug fixes, docs, a module within the current contract. Unsure:
open an issue and ask.

1. Discuss the idea in an issue or GitHub Discussion first (it may already be planned).
2. Open an issue titled `rfc: <short name>`, in English: problem, proposal, alternatives considered, how it works on
   both SQLite and PostgreSQL, what it breaks for existing users.
3. Maintainers and the community comment; the author updates the text. After seven days with no unresolved objection,
   a maintainer labels it `accepted`, or closes it as `rejected` with the reason.
4. Accepted RFCs are implemented in later pull requests linking the RFC issue. An RFC changing a lasting rule also
   updates [`docs/DECISIONS.md`](../docs/DECISIONS.md).

## Issue and pull request labels

| Label                       | Meaning                                                                  |
| --------------------------- | ------------------------------------------------------------------------ |
| `good first issue`          | Small, well described, a maintainer will help                            |
| `help wanted`               | Contribution wanted; any size, not necessarily easy                      |
| `bug`                       | Does not work as documented                                              |
| `enhancement`               | A new feature or improvement                                             |
| `documentation`             | Docs only                                                                |
| `question`                  | A usage question (prefer GitHub Discussions)                             |
| `needs-reproduction`        | Not reproduced yet; the reporter is asked for steps                      |
| `needs-rfc`                 | Too big for a pull request alone; write an RFC first                     |
| `breaking-change`           | Changes the stable contract tier; needs a deprecation path               |
| `security`                  | Handled privately first; see [`SECURITY.md`](SECURITY.md)                |
| `module`, `module:<name>`   | Concerns a module (and which one)                                        |
| `db:sqlite`, `db:postgres`  | Reproduces on one database only                                          |
| `wontfix`, `duplicate`      | Closed with a reason                                                     |

A maintainer or the owner creates these once in the repository settings (a file cannot create labels).

## Code of conduct and conflicts

Everyone follows the [code of conduct](CODE_OF_CONDUCT.md); conduct reports go to its contact, not a public issue.
Technical disagreements follow the decision rules above.

## Changing this document

A pull request approved by the project owner. Files deciding who is exempt from checks or how releases are made
(`.github/`, `scripts/`) are listed in `.github/CODEOWNERS`; this binds only when the repository settings require a
**code owner review** on `main` (a project owner setting, see `docs/OPENSSF.md`).
