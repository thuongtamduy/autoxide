- Module `sepay`: a bank transaction without a bank reference but with the balance after it (`accumulated`)
  gets the same duplicate key whether it arrives by webhook or is read back through the API (a hash of
  account, time, direction, amount and that balance); it was stored twice, the second copy landing in the
  reconciliation queue as unexplained money. Two real payments with the same time, amount and content (two
  buyers paying one static QR code in the same second) still stay two. Without either, the key is still the
  source's own id.
