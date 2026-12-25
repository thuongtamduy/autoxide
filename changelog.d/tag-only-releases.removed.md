- Releases no longer publish a Docker image on `ghcr.io`, Linux, macOS and Windows binaries, SDK packages, SBOM files,
  checksums, signatures or attestations, and `docs/VERIFYING.md` is gone. Images and files of releases up to 0.7.0 get no
  updates.
- `cargo xtask publish-check` and the rule `publish-ready` of `cargo xtask check`: no crate goes to crates.io, and the
  crates are marked `publish = false`.
