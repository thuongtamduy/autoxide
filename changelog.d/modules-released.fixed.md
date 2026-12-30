- Kernel: dropping the program (a `TestApp`, a stopping server) now drops everything modules registered, setting guards,
  rules and stores, usage counters, tenant seeds and erase hooks, share targets, file storage and the sources of the work
  inbox, search and figures included. A guard may hold its module's service: it no longer keeps the whole program alive.
