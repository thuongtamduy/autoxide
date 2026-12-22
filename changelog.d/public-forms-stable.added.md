- Public forms of a module on the stable Rust contract, no `unstable` feature needed: `autoxide_kernel::antispam`
  (`SpamGuard`, `Submission`, `Limits`, `Checked`, `Verdict`, `Claim`: signed form token, ALTCHA challenge, one record per
  token) and `autoxide_kernel::throttle` (`Throttle`, `Outcome`, `address_key`). Example: "Public forms" in the module
  guide.
- `HelperTable::Throttle` and `HelperTable::AntispamNonces`: `helper_tables` creates `<module>_throttle` and
  `<module>_antispam_nonces`.
- `Routes::body_limit(bytes)`: a request body limit for the routes added so far, smaller (a public form) or larger (an
  upload) than `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`.
- The job worker deletes expired form tokens of every module once an hour.
