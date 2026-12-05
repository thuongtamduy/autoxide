- Configuration is split into **stable** and **advanced** settings. `.env.example` now starts with the 60 stable settings
  (enough for a minimal production install) followed by an "Advanced" part; no variable changed name or default. A new
  generated file, `docs/config.json`, lists every setting with its tier, default and description, and `cargo xtask
  api-diff` compares its stable settings with the last release. In Rust, `Setting::stable()` marks a stable setting.
  The deployment guide (`docs/DEPLOY.md`) lists only the stable settings and points to `.env.example` for the rest.
