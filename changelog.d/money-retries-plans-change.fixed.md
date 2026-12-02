- Module `plans`: sending the same plan change again (`POST /api/v1/plans/subscription/change`, MCP tool
  `plans.change_subscription`) changes nothing more: no new event, no new charge. The unused `reference` field is
  removed from the request (a body that still sends it is rejected as an unknown field).
