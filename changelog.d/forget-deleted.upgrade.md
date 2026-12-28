- **If you ran 0.9.0 or 0.9.1 and split or erased tenants**: those releases sweep the data of everyone who has no account in any tenant,
  this one only of people whose account deletion counts in the tenant. Upgrade before you erase a tenant that others were split off from.
  In each tenant split off from another, `GET /api/v1/audit?action=auth.user_deleted&actor_kind=system` lists whom the sweep
  handled there; what should have stayed comes back only from a backup.
- **Do not run 0.9.0 or 0.9.1 next to this release overnight.** Stop every server and worker of the old release: its nightly job still
  sweeps by the old rule, and an account deleted through it leaves no record.
- **Accounts deleted before this release** have no proof of the deletion on record, so `privacy.forget_gone` leaves what modules still
  hold about these people alone. Run the upgrade after the nightly run (from 02:00 to 05:00 Vietnam time) of the release you have, so
  that it handles the deletions of the last day. To erase someone it leaves, use `POST /api/v1/privacy/subjects/{id}/erase`.
- **Only the deletion of a person's last account counts for the sweep.** A split or a merge can leave one person with an account in two
  tenants. Deleting the first still erases what the modules of that tenant hold at that moment, but data written there afterwards stays
  until someone asks that tenant to erase it, even once the second account is gone too. A deletion while a tenant is being moved, or a
  database does not answer, is treated the same way when it cannot be told whether it was the last account.
- **Tenants that were split.** Someone who deletes their account at one tenant is not erased at the other. When they ask the other tenant
  too, or your transfer agreement makes you pass requests on, staff of that tenant erase them there
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/PRIVACY.md#people-whose-account-is-gone)). A tenant you kept suspended
  after a split may be erased: that touches nobody's data in the tenants split off from it. Back it up first if you may still need it.
- **Modules in your own repository** need no change. `PersonalData::people` keeps its signature; listing an id no longer leads to its
  data being erased only because no account is found. A test that deletes a row of `auth_user` by hand and expects the sweep to erase
  that person deletes the account through the API instead (`DELETE /api/v1/auth/users/{id}`).
- **Splits and merges under way.** Let them end before the upgrade, or resume them after it. A run still `planned` that was planned more than a
  day ago becomes `failed` when it is resumed or its job runs: start a new one.
