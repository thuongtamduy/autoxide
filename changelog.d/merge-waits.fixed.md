- Merging tenants waits for the queued events and due jobs of the receiving tenant too, not only of the merged one. Before,
  an account deleted in the receiving tenant whose data was still being erased took with it the files of the same person's
  account in the other tenant. Not done in time: the run fails before anything is copied and both tenants serve again.
