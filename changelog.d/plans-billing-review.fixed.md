- Module `plans`: a subscription to a plan sold at a price always names a price (`price_id` is
  required on sign-up, provisioning, assigning and changing plan); assigning a priced plan without a
  trial opens the `initial` billing period; canceling a subscription voids its open billing periods;
  voiding the billing period that kept a subscription past due puts it back in order; app store
  notifications of an older purchase no longer change a subscription paid another way; buying in an
  app store voids the operator's open billing periods; resuming a canceled priced subscription stays
  read-only until its `initial` period is paid.
- Module `plans`: the lifecycle, renewal and reminder jobs go through every due subscription (rows
  that cannot move no longer fill the batch) and one tenant's error no longer stops the run; the
  "near a limit" notice no longer counts a part without its own maximum as full.
