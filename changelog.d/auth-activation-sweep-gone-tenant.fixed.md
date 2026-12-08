- `auth`: the job that expires role activations no longer stops for every tenant when the database holds activation
  rows of a tenant missing from the registry; such rows are marked expired, with a warning.
