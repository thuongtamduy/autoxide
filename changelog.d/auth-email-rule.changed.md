- Module `auth`: account emails (sign-up, invitations, SCIM, email change) are checked with the
  kernel's single email rule (`email::is_valid`) instead of the module's own HTML5 rule: an address
  needs a dot in its domain (`abc@bar` is refused), IP-literal domains are refused, letters outside
  ASCII are accepted before `@`, and invisible or look-alike characters are refused everywhere.
  The error of a refused address is the kernel's `email` field error. Existing accounts are not
  re-checked and still sign in.
