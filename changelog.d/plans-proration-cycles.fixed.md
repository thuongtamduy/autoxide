- Plans: changing between prices of different cycles (monthly ↔ yearly, or another `interval_count`) now prices both
  over the current period by the calendar (whole cycles, then the rest by the second) and charges the difference for
  the time left, rounded down to the minor unit; upgrade or downgrade is decided on the same measure. It used to take
  the target price's raw amount, so moving from monthly to yearly overcharged and from yearly to a dearer monthly price
  charged nothing. Same-cycle upgrades charge as before. Paying a proration period no longer moves the start of the
  current period.
