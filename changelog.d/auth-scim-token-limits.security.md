- Module `auth`: SCIM tokens expire (`expires_in_days`, 1 to 365, default 365) and may be limited to the identity
  provider's addresses (`allowed_ips`); an expired token or a call from elsewhere gets 401. Tokens created before
  expire 365 days after their creation, but not sooner than 30 days after the upgrade; expired tokens no longer count
  toward the limit of 5.
