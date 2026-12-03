- Kernel: one email rule. `#[validate(email)]` now checks addresses exactly like `email::is_valid`
  (the rule services already used) instead of the HTML5 rule: an address needs a dot in its domain
  (`a@b` is refused), consecutive or edge dots in the part before `@` are refused, IP-literal domains
  (`a@[127.0.0.1]`) are refused, and letters outside ASCII are accepted before `@` (`tên@example.vn`).
  Both refuse invisible Unicode formatting characters (category `Cf`, such as U+202E or U+200D) in
  the address, which `email::is_valid` used to accept.
