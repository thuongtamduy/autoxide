- **If you ran 0.9.0 or 0.9.1 and split or erased tenants**: those releases sweep the data of everyone who has no account in any tenant,
  this one only of people whose account deletion counts in the tenant. Upgrade before you erase a tenant that others were split off from.
  In each tenant split off from another, `GET /api/v1/audit?action=auth.user_deleted&actor_kind=system` lists whom the sweep
  handled there; what should have stayed comes back only from a backup.
- **Do not run 0.9.0 or 0.9.1 next to this release overnight.** Stop every server and worker of the old release: its nightly job still
  sweeps by the old rule, and an account deleted through it leaves no record.
- **Accounts deleted before this release** have no proof of the deletion on record, so `privacy.forget_gone` leaves what modules still
  hold about these people alone. Run the upgrade after the nightly run (from 02:00 to 05:00 Vietnam time) of the release you have, so
  that it handles the deletions of the last day. To erase someone it leaves, use `POST /api/v1/privacy/subjects/{id}/erase`.
- **Tenants that were split or merged.** Someone who deletes their account at one of them is not erased at the other, and a person with an account
  in both counts as gone only once the last one is deleted. When they ask the other tenant
  too, or your transfer agreement makes you pass requests on, staff of that tenant erase them there
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/PRIVACY.md#people-whose-account-is-gone)).
- **`PersonalData::people` of modules in your own repository** keeps its signature; listing an id no longer leads to its
  data being erased only because no account is found. A test that deletes a row of `auth_user` by hand and expects the sweep to erase
  that person deletes the account through the API instead (`DELETE /api/v1/auth/users/{id}`).
