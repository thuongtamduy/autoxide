- Set the setting `organizations.timezone` (for example `Asia/Ho_Chi_Minh`) on every unit that has a support policy or a
  voice line: the old per-policy and per-line `utc_offset_minutes` (default 420) is dropped and cannot be converted, so
  a unit without the setting now counts working hours and call-back hours in UTC. Clients that send
  `utc_offset_minutes` to `PUT /api/v1/support/policies/{org_id}` or `PUT /api/v1/conversations/voice/lines/{org_id}` get
  a `422`; `GET` policy responses now include a read-only `timezone` that a client must leave out when it sends the
  policy back.
