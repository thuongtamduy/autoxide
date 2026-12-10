- Kernel REST: removed user pins (`/api/v1/me/pins`), saved list views (`/api/v1/me/views`, the
  permission `kernel.views.share` and the OpenAPI extensions `x-autoxide-list` / `x-autoxide-filters`),
  "What's new" (`GET /api/v1/kernel/whats-new`), snoozing and assigning work
  (`/api/v1/me/work/{key}/snooze|assign`, the `assigned` and `include_snoozed` filters and the
  `assignee_id` / `snoozed_until` fields of `GET /api/v1/kernel/work`), notes on records
  (`/api/v1/kernel/records/{kind}/{id}/notes`, the event `kernel.record_note_added`), dual control
  (`/api/v1/kernel/dual-control`, `Manifest::dual_control`, `unstable::approvals::second_person`,
  several requests in one `Autoxide-Approval` header) and the WebSocket event stream
  (`GET /api/v1/kernel/events/ws`, `SignalTopics`). The record activity
  (`GET /api/v1/kernel/records/{kind}/{id}/activity`) now lists only the events of the record; its
  items lost `kind` and `mentions`. The work inbox and the SSE event stream stay.
- Kernel: removed data residency (`kernel_tenants.data_residency`, the country of a placement,
  `autoxide placement country`, the error `tenant_residency_violation`), return-address checks
  (`unstable::tenancy::check_return_url`), distribution of records from a parent tenant to its child
  tenants (`unstable::tenancy::distribution`), sample data (`SampleData`; `autoxide demo` loads none),
  the tenant setting `kernel.business_model`, search suggestions (`unstable::suggest`), the swappable
  search index (`unstable::search::{SearchIndex, SearchSource, SearchBackend}`,
  `AUTOXIDE_SEARCH_BACKEND`, the task `kernel.reindex`; `TextSearch` stays) and the SMS template
  helpers (`check_sms_template`, `tenant_sms_text`, `sms_disabled`). `autoxide_kernel::money` is now
  `autoxide_kernel::currency` with `Currency` and `CURRENCIES` only: the `Money` type and its
  arithmetic are gone, and an unknown code is `currency_unknown`.
- Module `organizations`: removed the public profile of units
  (`/api/v1/organizations/units/{id}/public-profile`, `organizations.profile.manage`, the event
  `organizations.public_profile_updated`, the record kind `organizations.store`,
  `OrgDirectory::opening_hours`), the public endpoints `/api/v1/organizations/public/{site, stores,
  storefront}` and the brand settings `organizations.brand_name`, `brand_logo`, `brand_icon`,
  `contact_phone`, `contact_email` and `social_links`. The module no longer needs `address`.
- Module `notifications`: removed the kind `notifications.mentioned` (it came from notes on records).
