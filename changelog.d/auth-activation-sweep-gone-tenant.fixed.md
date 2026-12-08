- `auth`: the job that expires role activations no longer stops for every tenant when a deleted tenant still has
  activation rows on the database; those rows are skipped with a warning.
