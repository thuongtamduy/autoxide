- OpenAPI: every operation now has a `description` besides its summary (`GET /api/v1/auth/me`,
  `GET /api/v1/auth/me/mfa`, `GET /api/v1/auth/scim/v2/Users/{id}`, `GET /api/v1/auth/scim/v2/Groups/{id}`
  had none), and the OpenAPI lint rejects an operation without one.
