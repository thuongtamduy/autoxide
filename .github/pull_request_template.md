## What and why

<!-- What it does and why. Link the issue: "Closes #…". -->

## Independent review result

<!-- Required for changes touching authentication / authorization / security, tenant isolation, money, tax, documents
(invoices, receipts) or a migration that deletes data (narrowing). The reviewer is another agent or person, reads only
the code, the contract and the invariants (not the author's conclusions) and tries to build a counter-example.
Otherwise delete this section and say why in one line. -->

- Needs independent review? <!-- yes / no (why not) -->
- Result: <!-- passed / blocking defects remain / not reviewed yet -->
- Blocking defects found, fixed and re-reviewed: <!-- list, or "none" -->
- Deferred (non-blocking): <!-- how many, or "none"; never list open defects in a public pull request -->

## Checklist

- [ ] `./gate.sh --quick` is green (CI runs PostgreSQL; the full `./gate.sh` is for releases)
- [ ] New code has tests that run on both databases (locally on SQLite; CI runs PostgreSQL)
- [ ] `README.md` and `README.vi.md` changed together (or neither)
- [ ] User-visible change has a `changelog.d/<name>.<section>.md` fragment (`CHANGELOG.md` untouched)
- [ ] API or setting changed: `cargo xtask regen` run
- [ ] New error `code` has a Vietnamese translation in the crate's `locales/vi.json`
