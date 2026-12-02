- Module `plans`: sending the same provisioning request again (`POST /api/v1/plans/provisionings`, MCP tool
  `plans.provision_tenant`) returns the provisioning already made for that slug (200, with its id) instead of 409
  `tenant_slug_taken`; a different request for a used slug still answers 409.
