- MCP: five tools now return the same typed result as their REST endpoint, with a matching
  `outputSchema`: `address.validate_address` returns the address in a single `data` envelope (was
  `data.data`), `auth.set_memberships` returns the list of memberships in `data` (was
  `data.memberships`), `support.link_ticket` returns the list of links in `data` (was `data.links`),
  and `catalog.add_prices` / `catalog.resolve_price` keep their fields but are now typed.
