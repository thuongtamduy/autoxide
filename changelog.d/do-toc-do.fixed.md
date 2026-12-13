- Module `webhooks`: `GET /api/v1/webhooks` (and the MCP list tool) no longer reads the whole delivery history of the
  endpoints on the page to find each one's latest delivery; the cost now follows the page size (about 30% more
  requests per second at 7 600 deliveries, more with a longer history).
