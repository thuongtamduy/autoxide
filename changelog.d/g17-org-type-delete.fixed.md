- Module `organizations`: deleting a unit type takes the organization tree lock, so a unit of that type created at the
  same moment can no longer outlive its type on Postgres.
