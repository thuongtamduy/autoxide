- Module `reporting`: moving report facts to another tree's store (`reporting.rehome`) now succeeds when an earlier run
  stopped halfway, and between two databases it deletes nothing from the old store unless every fact reached the new
  one (it fails instead, so no fact is ever lost).
