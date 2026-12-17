- Module `address`: the hourly job `address.import_bundled` imports the lists shipped with the server on a new
  installation (and after an update that ships a newer list), so addresses can be checked without running
  `autoxide task address.import` by hand. Migration `m0004_jobs` adds the module's job table.
