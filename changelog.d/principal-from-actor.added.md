- `Principal::from_actor(&event.actor, tenant)`: the caller for work that follows an event, with the person, the credential and
  the MCP mark (`via_mcp`) of the event's actor, so what the work records keeps `details.access.via: "mcp"`. It holds no
  permission and no role; work that needs them keeps using `Principal::snapshot` and `recheck`.
