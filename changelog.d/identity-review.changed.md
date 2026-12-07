- Module `auth`: the check that a session is still live, made on every request with an access token,
  uses a new partial index; with a month-long session it went from about 5.7 ms to 0.02 ms on PostgreSQL.
- Module `auth`: membership lists read the names of all their units in one query, and
  `PUT /api/v1/auth/users/{id}/memberships` with more than 100 units is refused before any unit is
  checked.
