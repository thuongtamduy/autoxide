- Module `reporting`: when a split or merge moved report facts between the stores of two root tenants that live on the
  same database, the facts were dropped from both stores (the new copy was skipped because the old row with the same id
  was still there, then the old row was deleted) and the rehome log still counted them. The facts now move in one
  transaction, and the log counts what moved.
