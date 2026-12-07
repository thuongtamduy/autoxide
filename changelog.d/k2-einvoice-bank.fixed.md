- E-invoices: a decrease adjustment is sent to the provider as a decrease. The e-invoice contract states amounts as
  sizes (never negative) and the increase / decrease direction per line (`EInvoiceLine::adjustment`); a line carries
  its `discount`, so the SePay connector no longer works it out from the unit price (it could be 1 dong off);
  `EInvoiceLine::new` returns an error instead of a wrong total; `EInvoice::exchange_rate` is a decimal (set for
  foreign-currency invoices booked in VND) and `EInvoice::check()` reports every problem before the invoice is sent.
  SePay gets `increase`, `decrease` (negative lines, as in its example), `combined` or `info` from the line
  directions.
- Ledger bank feeds: a transfer is matched to the receiving account by bank BIN and account number when the provider
  gives the BIN (`BankAccountRef::bank_bin` is now a `BankBin`); a pull feed books only movements of the account it
  reads. With no BIN and the same account number at two banks, an incoming transfer goes to the reconciliation queue
  with the candidate accounts (and can be matched to a payment waiting on one of them), an outgoing one is ignored;
  the SePay pull feed refuses to read when the SePay company has two accounts with that number.
