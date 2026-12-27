- `privacy`: extending a request at the moment its reminder was due no longer sends one reminder too many.
- `privacy`: a module that fails or panics while listing the people it holds data about no longer stops the nightly sweep for
  the other modules. Metric `kernel_people_failures_total`, alert `AutoxidePersonalDataSweepIncomplete`.
- `files`: deleting the account of someone who trashed files or revoked links on thousands of files works in batches.
- `auth`: after a split, the new tenant no longer keeps the id of a staff member of the other tenant who recorded an identity
  verification.
- Test kit: the check against `docs/openapi.json` accepts a status range (`2XX`) and the media type `*/*`.
