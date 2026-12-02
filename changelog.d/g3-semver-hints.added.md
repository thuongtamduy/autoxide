- Guide [Moving your module to a newer Autoxide](docs/guides/upgrading-modules.md) (also in Vietnamese): reading
  `### Breaking (Rust)`, changing the tag, the usual compiler errors and their fixes. Each `### Breaking (Rust)`
  line now names the changed item and the file it was in; on pull requests the CI summary adds how to keep the change
  compatible and a link to the rule (`cargo xtask semver --hints`).
