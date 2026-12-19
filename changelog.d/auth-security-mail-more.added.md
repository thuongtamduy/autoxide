- Module `auth`: new security mails to the account owner when an MCP / OAuth client is approved, when two-step sign-in
  codes are paused after wrong codes, when password sign-in is paused after wrong passwords, when they create a SCIM
  token, and when the account signs in from a country none of its sessions came from (event
  `auth.new_country_sign_in`, recorded when the trusted proxy sends a country). Alerts that others can trigger again
  are limited to one mail per hour.
