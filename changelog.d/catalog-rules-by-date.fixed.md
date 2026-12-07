- Module `catalog`: a restricted-goods rule or a required category attribute that starts or stops applying on a
  date (the `vn` pack bans nitrous oxide from 2027-01-01 and changes tobacco on 2027-03-01 and 2027-07-01) is
  applied on that day by the daily job: products of those categories are recomputed and a product on sale that
  is no longer `ready` is taken off sale. The job works at the start of the day in Vietnam (00:00–01:00), not at
  07:00 as the UTC daily schedule did.
- Module `catalog`: effective dates and document expiry dates are compared with the date in Vietnam, not the UTC
  date.
- Module `catalog`: moving a category recomputes the readiness of the products below it; a product on sale that
  now falls under a prohibited-goods category is taken off sale.
