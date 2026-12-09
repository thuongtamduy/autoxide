- Module `plans`: a payment reminder whose mail could not be queued is given back and sent on the next run; a billing
  period paid or voided while a reminder run is going no longer gets a reminder.
- Module `plans`: changing, cancelling or resuming a subscription paid through an app store is refused inside the
  write itself (after locking the subscription), so a store purchase bound at the same moment cannot slip through;
  platform staff can still cancel it.
- Module `reporting`: running a split / merge report move again (a retried job) keeps one log row for that move.
- Module `plans`: the cross-tenant reason `plans.operator` is split into `plans.staff_subscriptions`,
  `plans.staff_billing`, `plans.plan_usage` and `plans.tenant_list`.
