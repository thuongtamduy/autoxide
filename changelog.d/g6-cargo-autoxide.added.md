- The `cargo autoxide` command (crate `autoxide-cli`, installed with
  `cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli`): `cargo autoxide new <module>`
  creates the repository of a module — the module, a server that runs it next to the official modules, tests on SQLite
  and PostgreSQL, `check.sh`, CI, README in English and Vietnamese, `AGENTS.md` — from a template embedded in the
  command, with no checkout of Autoxide; `cargo autoxide check` checks the modules of such a repository against the
  rules of the core and prints how to fix each finding.
