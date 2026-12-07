- Module `auth`: sign-in throttling counts every spelling of a customer's email (surrounding spaces,
  letter case) against the same account, as it already did for staff, and the email typed at sign-in
  can no longer reach the counters that guard an account's current-password and two-step checks.
- Module `auth`: signing out, or a refresh token being reused, now also ends a refresh that was being
  exchanged at the same moment on PostgreSQL; before, the token issued by that refresh could outlive
  the ended session.
- Module `auth`: a sign-in link sent to the old address stops working once the email change is
  confirmed, like a password reset link.
- Module `auth`: accounts with no email (phone-only customers) are never found by an empty email, and
  checking the current password of such an account checks that account.
- Module `auth`: an external sign-in provider links itself to an existing account only when the person
  who configured it covers every permission of that account at least as widely (unit and depth, not
  only the permission name) and could give each of its roles.
- Module `auth`: a permission banned by any of a person's roles in their own tenant stays banned when
  they enter a child tenant through a delegation, or a tenant through support access.
