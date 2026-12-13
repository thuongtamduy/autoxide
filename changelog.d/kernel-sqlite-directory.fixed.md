- Kernel: the directories created for the SQLite file are readable only by the user running Autoxide (`0700`, on
  Unix); existing directories keep their permissions. A `DATABASE_URL` path with `%xx` escapes now creates the
  directory at the decoded path, where the file is opened.
