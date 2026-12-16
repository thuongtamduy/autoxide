- Module `auth`: listing the members of a unit (`PermissionHolders::members`, used to notify every member of a unit)
  no longer slows down page after page on a unit with many members: walking 100 000 members at the root took 83 s on
  SQLite and now takes about 3.4 s (Postgres: up to 8.7 s, now about 2 s); small units stay fast.
