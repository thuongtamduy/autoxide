- A tenant split or merge that stopped (for example when the tenant's queues did not drain in time) failed to
  record its `failed` state on PostgreSQL; it now records the error and the tenants work again.
