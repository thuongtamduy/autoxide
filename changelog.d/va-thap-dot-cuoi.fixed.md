- Module `auth`: when a tenant's plan drops the `auth.api_keys` feature, work that runs on behalf of an API key
  (for example a webhook owned by the key) stops, as the key itself does; it resumes when the feature comes back.
- Module `auth`: API key rows in the shape issued before keys carried their tenant (`axk_…`, which no longer
  authenticate) no longer count toward the limit of keys per user, and no longer count as an active credential.
  They stay listed so they can be revoked.
- Module `auth`: a sign-in provider's decision to link to an existing account, or to give its default role, now
  compares roles against the latest committed data rather than a possibly lagging read replica.
