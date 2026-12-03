- Kernel: one email rule. `#[validate(email)]` now checks addresses exactly like `email::is_valid`
  (the rule services already used, applied to the lowercased value) instead of the HTML5 rule. An
  address needs a dot in its domain (`a@b` is refused); consecutive or edge dots before `@` and
  IP-literal domains (`a@[127.0.0.1]`) are refused; letters outside ASCII are accepted before `@`
  (`tên@example.vn`). Lengths are counted in bytes: at most 254 for the address, 64 before `@`, 63
  per domain label. A domain with letters outside ASCII must be in its canonical IDNA form (lowercase,
  NFC, no fullwidth or compatibility letters such as `ｅ` or `²`), and its `xn--` form must fit the
  same limits.
