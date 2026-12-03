- `autoxide cli-manifest` prints the contract of the command line (commands, options, exit codes) as
  JSON; it is kept in `docs/cli.json`, and `cargo xtask api-diff` reports breaking changes to it
  (from 1.0 it fails on them). `docs/COMPATIBILITY.md` now spells out the CLI contract and a new
  section "Backup and export files": both carry a format version, and every release reads the
  files of every earlier one.
