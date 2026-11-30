- Binaries for macOS (Apple silicon and Intel) and Windows are now built by a reusable workflow
  (`native-binaries.yml`) that a pull request can also run without a tag (`native-dry-run.yml`), and each archive is
  started once (`--version`, `demo --help`) before it is attached. `docs/VERIFYING.md` and `docs/DEPLOY.md` say which
  file to take and how to check it.
- The dev container (`.devcontainer/`) now starts a PostgreSQL 16 next to the workspace and installs the pinned
  toolchain and gate tools with `scripts/cloud-setup.sh`; `CONTRIBUTING.md` explains how to use it in a Codespace.
