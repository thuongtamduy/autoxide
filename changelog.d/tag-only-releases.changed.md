- A release is now a git tag `vX.Y.Z` with its notes on the GitHub release page, and nothing else. Install and try
  Autoxide by building a tag from source (`README.md`, `docs/DEPLOY.md`); the `Dockerfile`, `compose.yml`, the
  quickstart and the Kubernetes example stay.
- `deploy/compose.quickstart.yml` runs from a checkout of a tag and builds the image there. Its Compose project is always
  `autoxide`, and its `.env` is `deploy/.env`.
- `cargo xtask upgrade-test` builds the old release from its tag instead of pulling an image: `--binary <path>` replaces
  `--image`, and `--print-tag` and `--build-only` are new.
