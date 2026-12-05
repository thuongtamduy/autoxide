- Advertising is capped at 3 SMS and 3 emails per recipient in a sliding 24 hours (Decree 91/2020/ND-CP
  Article 13 clause 5), counted together for `notifications` and `newsletter` by `compliance` (trait
  `MarketingLimits`). A notification over the cap waits for a free slot and is skipped with `marketing_limit`
  after 24 hours; a newsletter mail over it is skipped with `advertising_limit`.
