- Plans: upgrading between prices of different cycles (monthly ↔ yearly, or another `interval_count`) now charges the
  rest of the period at the difference of the two prices per second, each spread over its own cycle, rounded down to
  the minor unit. It used to take the target price's raw amount, so moving from monthly to yearly overcharged and from
  yearly to a dearer monthly price charged nothing. Same-cycle upgrades charge as before. A price in another currency
  than the current one is refused with 409 `plans.currency_mismatch`.
- Plans: a tenant provisioning left `pending` or `running` for over an hour (the process running it died, e.g. a stopped
  `autoxide tenant create`) can be run again with `POST /api/v1/plans/provisionings/{id}/retry`, or by running the same
  `tenant create` command again; each run claims the provisioning first, so two runs never overlap.
