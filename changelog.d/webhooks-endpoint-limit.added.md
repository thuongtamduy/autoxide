- Webhooks: a tenant's plan can now cap how many webhook endpoints it keeps, with the new limit `webhooks.endpoints`
  (paused and turned-off endpoints count too). Creating one past the cap answers `403 webhooks.endpoint_limit_exceeded`
  (REST and MCP); deleting an endpoint frees its slot. With no plan, or a plan that does not set the limit, endpoints stay
  unlimited.
