- Tax pack `vn` version 10: PIT withheld by a marketplace from a resident household business is reduced by 30% from
  2026-10-29 to 2027-12-31 while the seller's yearly revenue in the platform's withholding scope is at most 10 billion
  VND (Resolution 43/2026/QH16, Decree 398/2026/ND-CP). `POST /tax/withholding` returns `reductions` (full components
  stay as they were); `ledger` keeps each seller's yearly revenue per book and applies the reduction only within the
  cap (a seller who already had withholding that year before the upgrade gets no reduction that year). Tax profiles
  have `tax_resident` (default `true`; a `PUT` without it keeps the stored value); non-residents get no reduction.
- `POST /customers/me/recently-viewed` stores the view, and `GET` returns the list, only with the consent
  `customers.recently_viewed`; withdrawing it deletes the list. Retention item `customers.recent_views` is `sensitive`; `ledger.bank_accounts`,
  `ledger.bank_transactions` (bank account data, kept as accounting records), `ledger.entries`,
  `ledger.withholding_years`, `customers.profiles` and `compliance.marketing_sends` are declared.
- `Ledger::check_return_url` has no default implementation any more: an implementation of the trait must check
  the payment return address itself.
