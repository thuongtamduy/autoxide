- Module `plans`: a write that succeeded (creating or changing a plan or its prices, assigning, changing, cancelling
  or resuming a subscription, claiming an app store purchase, setting the billing profile, a provisioning step) no
  longer answers 404 when the read replica lags: the result is read from the latest committed rows. The check that
  a subscription is billed through an app store, the billing profile used on invoices and the billing period a
  payment is collected for are read the same way.
