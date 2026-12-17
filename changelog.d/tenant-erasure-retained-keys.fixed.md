- Erasing a tenant no longer makes encrypted values in retained tables unreadable: a module lists the key
  purposes of its retained tables with `Manifest::retained_keys`; those data keys are wrapped again with the
  installation key and kept before the tenant key is destroyed (migration `m0006_retained_data_keys`), every other
  data key of the tenant is deleted. `DataKeysOn::discard` removes them once the kept rows are gone.
- Module `audit`: right before a tenant is erased, a final checkpoint of its audit chain is signed and sent to the
  checkpoint store (when one is configured); the chain and checkpoint keys are kept with the retained audit log, and
  dropped by `audit.purge` once its last entry is removed. An erasure stops, with nothing deleted, if that checkpoint
  cannot be made.
