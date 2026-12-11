- Module `auth`: when a tenant's plan drops the `auth.api_keys` feature, work set up by an API key (for example a
  webhook owned by the key) is stopped the same way as when the key is revoked; a paused webhook must be turned on
  again after the feature comes back.
- Module `auth`: API key rows in the shape issued before keys carried their tenant (`axk_…`, which no longer
  authenticate) no longer count toward the limit of keys per user and no longer count as an active credential, so
  webhooks owned by such a key are paused. The rows stay listed so they can be revoked.
- Module `auth`: the limit of API keys per user holds when keys are created at the same time, and rotating a key
  that was already replaced counts toward the limit.
- Module `auth`: a sign-in provider's decision to link to an existing account, or to give its default role, and the
  lookup of an account by email now read the latest committed data rather than a possibly lagging read replica.
