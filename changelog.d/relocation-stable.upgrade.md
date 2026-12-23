- Finish every split or merge of tenants in progress before upgrading (`autoxide tenant relocation-status <id>` says
  `done` or `failed`): a run frozen by an older version goes on under the older rules for undeclared tables and tables
  with one row per tenant.
