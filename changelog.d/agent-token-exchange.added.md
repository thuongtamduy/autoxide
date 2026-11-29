- OAuth token exchange (RFC 8693) at `POST /api/v1/auth/oauth/token`: a client holding an access token can mint a
  narrower, short-lived token for another agent (`scope` a subset of its own, optional `actor_name`), with no refresh
  token. It shows up as its own approval (`parent_grant_id`, `actor_name`) in the person's list, can be revoked alone,
  and is revoked with the original approval. Authorization server metadata lists the new grant type.
