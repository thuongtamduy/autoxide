- `compose.yml` and `compose.quickstart.yml` upgrade with `autoxide upgrade` (service `upgrade`, replacing `migrate` and
  `AUTOXIDE_MIGRATE_ON_START`): the databases with pending migrations are backed up into the new `backups` volume first.
  The Kubernetes example runs `autoxide upgrade --backup recent` in the Job `autoxide-upgrade-<version>`, relying on the
  scheduled backups in S3. The image has a `/var/lib/autoxide/backups` directory for that volume.
- The Kubernetes example sets `AUTOXIDE_MODULES` like `compose.yml` (official modules plus tax, ledger, invoices and
  the commerce modules). DEPLOY explains how to go back with Compose (`rollback --to` with the new image, then the old
  image) and the `backups` volume with the 0.21.0 image.
