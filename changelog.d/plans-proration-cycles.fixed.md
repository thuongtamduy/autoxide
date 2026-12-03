- Plans: changing between prices of different cycles (monthly ↔ yearly, or another `interval_count`) now prices both
  over the current period by the calendar (whole cycles, then the rest by the second) and charges the difference for
  the time left, rounded down to the minor unit; upgrade or downgrade is decided on the same measure. It used to take
  the target price's raw amount, so moving from monthly to yearly overcharged and from yearly to a dearer monthly price
  charged nothing. Same-cycle upgrades charge as before. Paying a proration period no longer moves the start of the
  current period.
- Plans: the next renewal period always follows the plan and price that apply to the next period: a change made after
  it was opened (`renewal_lead_days` before the end) voids it and opens it again at the new price (it used to renew at
  the old price), and once it is paid the change is refused with 409 `plans.renewal_already_paid`. Leaving a priced plan
  for a free one and coming back no longer leaves the subscription with nothing to pay at renewal. Paying a proration
  period after the period ended no longer grants a whole new period nor a fresh grace period: the subscription stays
  overdue with a renewal period to pay. An operator assigning a new price (`PUT /plans/tenants/{id}/subscription`)
  follows the same rules, and a price in another currency is refused there too. A price in another currency than the current one is refused with 409
  `plans.currency_mismatch`.
- Plans: a tenant provisioning left `pending` or `running` for over an hour (the process running it died, e.g. a stopped
  `autoxide tenant create`) can be run again with `POST /api/v1/plans/provisionings/{id}/retry`, or by running the same
  `tenant create` command again. Each run claims the provisioning first and stops if another run has taken it over, so
  two runs never overwrite each other.
