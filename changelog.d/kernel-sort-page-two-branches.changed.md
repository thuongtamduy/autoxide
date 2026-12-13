- Kernel: a page ordered by a sort column (`Find::page_by`, `Find::page_by_keyed`) for a caller who sees their own
  records plus records shared with them runs as two index-driven queries, as the default page already did. Module
  `notes`: a list sorted by `title` or `updated` for such a user no longer reads every note of the tenant.
