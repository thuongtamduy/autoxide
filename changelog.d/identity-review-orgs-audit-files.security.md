- Module `organizations`: moving a unit is refused (`organizations.move_widens_access`, 403) when it
  would give the person moving it a permission on that unit that they do not have now.
- Module `audit`: an event about an account that arrives after the account's deletion is stored like
  the deletion left the other entries (who did what and when, no personal data), and the invited
  address of `auth.invitation_created` / `auth.invitation_revoked` is kept only as a hash.
