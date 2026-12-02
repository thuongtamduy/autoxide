- PostgreSQL 19 is supported and recommended (with SQLite); 16, 17 and 18 stay supported. `compose.yml` now uses
  PostgreSQL 19, the CI tests 16, 18 and 19, and `autoxide doctor` knows 19. An installation running on PostgreSQL
  18 moves its data with a backup and a restore: see "Move from PostgreSQL 18 to 19" in `docs/DEPLOY.md`.
