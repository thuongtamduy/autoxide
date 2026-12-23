- Module `auth`: syncing the roles of a large SCIM group runs less than half the database statements per person (18
  instead of 44 for a person who receives one role, not counting the plan's own seat bookkeeping), so a write that adds
  hundreds of members finishes sooner.
