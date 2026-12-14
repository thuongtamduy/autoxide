- Module `notifications`: `GET /me/inbox/unread-count` counts from an index alone (migration
  `m0005_unread_count_index` replaces `notifications_inbox_unread_idx` with `(tenant_id, user_id, read_at, done, id)`).
  On 1 000 000 inbox rows the count for a user with 6 000 unread items drops from 11.4 ms to 0.17 ms on SQLite and from
  1.0 ms to 0.54 ms on PostgreSQL.
