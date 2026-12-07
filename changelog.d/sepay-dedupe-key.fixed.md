- Module `sepay`: a bank transaction without a bank reference gets the same duplicate key whether it arrives
  by webhook or is read back through the API (a hash of account, time, direction, amount and content); it was
  stored twice, the second copy landing in the reconciliation queue as unexplained money.
