- `autoxide copy`, `autoxide backup` (and scheduled backups) and `autoxide restore` carry the tables of
  turned-off modules along wherever the source database has them, instead of refusing to run; a restore
  applies those modules' migrations to the new database first, and the file contents go along even when
  module `files` is turned off.
