- Module `auth`: the member count the plan usage reconciliation reads now reads the latest commit, so a lagging read
  replica no longer under-counts seats right after a tenant merge or a role change.
