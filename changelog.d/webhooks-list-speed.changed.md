- Module `webhooks`: `GET /api/v1/webhooks` (and the MCP tool `webhooks.list_endpoints`) answers much faster; the
  response is the same. The upgrade rebuilds an index of the table of webhook deliveries (migration
  `m0006_latest_delivery_index`): writes to that table wait while the index is built, which takes longer the more
  deliveries are kept.
