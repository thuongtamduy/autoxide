- Module `mail`: releasing a suppressed address decides from the primary database, not a lagging read replica,
  so a release right after a suppression is never skipped.
