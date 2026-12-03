- Module `auth`: account emails (sign-up, invitations, SCIM, email change) are checked with the
  kernel's single email rule (`email::is_valid`) instead of the module's own HTML5 rule. Newly
  refused: a domain without a dot (`abc@bar`), IP-literal domains, leading, trailing or doubled dots
  before `@`, Unicode domains not in canonical IDNA form, invisible characters and look-alikes of `@`
  or `.`; lengths are counted in bytes. Newly accepted: letters and digits outside ASCII before `@`
  (`người@ví-dụ.vn`); other characters outside ASCII (combining marks, symbols, emoji) are refused. A
  refused address gets the kernel's `email` field error (no `email_max_length` parameter any more).
  Existing accounts are not re-checked and still sign in; a SCIM `PUT`/`PATCH` re-checks the email
  it sends.
