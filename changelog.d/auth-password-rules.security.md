- Module `auth`: passwords are normalized to Unicode NFKC before hashing, so a password typed with
  decomposed accents (macOS) signs in where it was set with composed ones (Windows, phones). Hashes
  stored earlier still verify and are rehashed at the next sign-in.
- Module `auth`: a new password may not contain the account's email (or the part before `@`), its
  name, the tenant's name or slug, or the service name; the error is the same field code
  `common_password` as for breached passwords.
