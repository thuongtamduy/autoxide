- `auth`: work done on a person's behalf outside a request (background jobs, automation rules) now reads their account
  and roles from the latest committed data, not from a read replica that may lag: disabling an account or removing a
  role right before such work runs takes effect for that run.
