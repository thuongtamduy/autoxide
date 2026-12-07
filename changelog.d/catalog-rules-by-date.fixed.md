- Module `catalog`: a restricted-goods rule or a required category attribute that starts or stops applying on a
  date (the `vn` pack bans nitrous oxide from 2027-01-01 and changes tobacco on 2027-03-01 and 2027-07-01) is
  applied on that day by the daily job: products of those categories are recomputed and a product on sale that
  is no longer `ready` is taken off sale. The job works at the start of the day in Vietnam (00:00–01:00), not at
  07:00 as the UTC daily schedule did.
- Module `catalog`: effective dates and document expiry dates are compared with the date in Vietnam, not the UTC
  date.
- Module `catalog`: moving a category recomputes the readiness of the products below it; a product on sale that
  now falls under a prohibited-goods category is taken off sale.
- Module `catalog`: loading a rules pack (`catalog.load_restrictions`) that adds a rule version or changes a rule's
  level, required documents or end date queues a readiness refresh of the categories using that rule, so a pack
  loaded late or a rule that becomes stricter takes products off sale at once. The rule also records the day it
  changed (`changed_on`, new migration `m0022_rule_changed_on`), and the daily job of every database refreshes
  those categories too, in case the immediate refresh was missed.
