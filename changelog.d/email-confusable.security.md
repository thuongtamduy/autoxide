- Email addresses with a part written only in letters of another script that look Latin (`аре` in Cyrillic reads as
  `ape`) are refused with the field code `email_confusable`, unless the top-level domain belongs to that script: a
  domain name under a delegated top-level domain written in it (`.рф`, `.бг`, `.ελ`, `.онлайн`…) or under `.ru`, `.gr`,
  `.am`…; the part before `@` only under a delegated top-level domain written in it. User, invitation, email change and
  SCIM requests now report `email_mixed_scripts` and `email_confusable` instead of the generic `email`.
