- Module `auth`: two changes to a sign-in provider at the same time no longer undo each other: a change starts from the
  latest saved version.
- Module `files`: merging a tenant into one that was split off from it gives a file both have back to its uploader. The
  receiving tenant's records keep using it, and a copy that went to the trash there no longer takes the uploader's file
  with it.
