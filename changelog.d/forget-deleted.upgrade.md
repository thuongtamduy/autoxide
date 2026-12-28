- **Accounts deleted before this release** have no proof of the deletion on record, so `privacy.forget_gone` leaves what modules still
  hold about these people alone. Run the upgrade after the nightly run (from 02:00 to 05:00 Vietnam time) of the release you have, so
  that it handles the deletions of the last day. To erase someone it leaves, use `POST /api/v1/privacy/subjects/{id}/erase`.
- **Tenants that were split.** Someone who deletes their account at one tenant is not erased at the other. When they ask the other tenant
  too, or your transfer agreement makes you pass requests on, staff of that tenant erase them there
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/PRIVACY.md#people-whose-account-is-gone)). A tenant you kept suspended
  after a split may be erased: that touches nobody's data in the tenants split off from it. Back it up first if you may still need it.
- **Modules in your own repository** need no change. `PersonalData::people` keeps its signature; listing an id no longer leads to its
  data being erased only because no account is found. A test that deletes a row of `auth_user` by hand and expects the sweep to erase
  that person deletes the account through the API instead (`DELETE /api/v1/auth/users/{id}`).
