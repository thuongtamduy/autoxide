- Releases now publish the packages from `.github/workflows/release.yml`: the TypeScript SDK to npm as
  `@autoxide/sdk` (with provenance), the Python SDK to PyPI as `autoxide-sdk` (wheel and sdist), and every crate
  except `xtask` and the `notes` sample module to crates.io (including `autoxide-cli`, so `cargo install autoxide-cli`
  works). Publishing uses Trusted Publishing (OIDC, no long-lived secret); release candidates go to the npm `next`
  dist-tag. See `docs/RELEASING.md`, "Đăng gói".
