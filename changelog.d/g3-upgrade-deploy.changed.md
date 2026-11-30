- `compose.yml` and `compose.quickstart.yml` upgrade with `autoxide upgrade` (service `upgrade`, replacing `migrate` and
  `AUTOXIDE_MIGRATE_ON_START`): the databases with pending migrations are backed up into the new `backups` volume first.
  The Kubernetes example runs `autoxide upgrade --backup recent` in the Job `autoxide-upgrade-<version>`, relying on the
  scheduled backups in S3. The image has a `/var/lib/autoxide/backups` directory for that volume.
