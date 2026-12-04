- Module `audit`: recent activity (`GET /api/v1/audit/activity` and the GraphQL field `audit_list_activity`) now
  lists only lines about records the caller may read, with the same organization-unit scope as reading the record
  itself. Each audit entry stores the unit of its record (`org_id`; existing entries are filled in by migration
  `m0011_activity_org`).
