- Plans: changing between prices of different cycles (monthly ↔ yearly, or another `interval_count`) now prices both
  over the current period by the calendar (whole cycles, then the rest by the second) and charges the difference for
  the time left, rounded down to the minor unit; upgrade or downgrade is decided on the same measure. It used to take
  the target price's raw amount, so moving from monthly to yearly overcharged and from yearly to a dearer monthly price
  charged nothing. Same-cycle upgrades charge as before. Paying a proration period no longer moves the start of the
  current period.
- Plans: a change made after the next renewal period was opened (`renewal_lead_days` before the end) voids that period
  and opens it again at the new price; it used to renew at the old price. Once that period is paid the change is
  refused with 409 `plans.renewal_already_paid`. A price in another currency than the current one is refused with 409
  `plans.currency_mismatch`.
- Plans: a tenant provisioning left `pending` or `running` for over an hour (the process running it died, e.g. a stopped
  `autoxide tenant create`) can be run again with `POST /api/v1/plans/provisionings/{id}/retry`, or by running the same
  `tenant create` command again. Each run claims the provisioning first and stops if another run has taken it over, so
  two runs never overwrite each other.
