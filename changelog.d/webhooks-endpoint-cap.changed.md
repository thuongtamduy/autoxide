- Module `webhooks`: every tenant keeps at most `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` endpoints (default 1000, at most
  10000), with or without a plan; past it, creating one answers `403 webhooks.endpoint_cap_reached`. An event now writes
  the deliveries of all its endpoints in one transaction per 100 endpoints instead of one per endpoint.
