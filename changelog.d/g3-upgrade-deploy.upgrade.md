- Docker Compose: the service `migrate` is now `upgrade`; scripts that ran `docker compose run migrate` run
  `docker compose run --rm upgrade` instead. It refuses to migrate when the backup fails, for example when a module
  turned off still holds data: turn the module back on, or take your own backup and run
  `docker compose run --rm upgrade upgrade --no-backup`. Kubernetes: rename the Job to `autoxide-upgrade-<version>`.
