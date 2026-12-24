- Module `auth`: `configured_by` of a sign-in provider now means the person who set both its `issuer` and `client_id`, or
  who confirmed them (`confirm_source`). Editing another field no longer changes it, and a change that lets more people in,
  made by someone else, needs that confirmation.
- Module `auth`: a link to a sign-in provider that was made automatically (by email or at sign-up) signs in to an
  account with permissions only while the person who vouches for the provider can give every one of them; otherwise
  `409 auth.oidc_link_required`. Links people make themselves, and accounts without permissions, are not affected.
