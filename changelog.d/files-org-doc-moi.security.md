- Files kept on local disk (including backups written through the storage contract) are now created readable only by
  the user running the server: new directories get mode `0700` and new files `0600` on Unix, set at creation. Existing
  directories and files keep their mode; tighten them with `chmod` if needed. Windows is unchanged.
