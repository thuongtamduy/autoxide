- Field-level masking: a caller who holds `<module>.read_personal` but whose session is too old for a tenant that
  marked it for step-up now gets `401 step_up_required` instead of a silently masked answer
  (`Principal::sees_personal`).
- Module `forms`: `forms.read_personal` is now granted per organization unit and unmasks only the submissions of
  forms at the units it reaches (also for search, exports and notification mails). Without it, `page_url` and
  `referrer` keep only scheme and host, and `ip_fingerprint` (also inside `consent`) reads `•••`.
- Module `newsletter`: without `newsletter.read_personal` a subscriber's `name` and every value of `attributes` are
  masked, like the email.
- Module `auth`: without `auth.read_personal` the invitee's email (and a name that is an address) is masked in the
  invitation list, revoke and resend answers. Accounts created from an invitation or an OIDC sign-in never get a
  full email address as display name (the part before `@` instead).
- A masked body carries its own `ETag` (`"…-masked"`, `version::Masked`): `If-None-Match` no longer answers `304`
  across the masked and the full representation; `If-Match` reads it as the same version.
- Module `auth`: accounts provisioned through SCIM never get a full email address as display name either. Module
  `forms` answers `403` naming `forms.read_personal` (instead of `404`) when you see a form but lack that permission at
  its unit for search, export or notification emails. A `step_up_required` for `read_personal` is raised before a
  write command changes anything.
- Module `newsletter`: the campaign template's masked recipient email reads `a•••@example.com` (kernel mask).
- Modules `comments` and `newsletter` mask `ip_fingerprint` (a comment's, a banned fingerprint, the one inside a
  subscription's consent proof) without their `read_personal`, like `forms`.
- `privacy::mask_url` keeps only scheme and host (paths carry emails, order numbers and tokens too);
  `privacy::mask_phone` shows at most half of a short number (8–9 digits keep 2 at each end).
