- Module `plans`: app store test purchases are accepted only with `AUTOXIDE_PLANS_STORE_SANDBOX=true`
  (`plans.store_sandbox_purchase` otherwise); a store notification is marked received in the same
  transaction that applies it, an older notification of the same purchase no longer moves the
  subscription back, and two tenants sending the same purchase at once get
  `plans.store_purchase_taken`; a subscription without a price on a plan that has prices renews at
  the plan's price.
