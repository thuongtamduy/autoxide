- Module `auth`: deleting an account also deletes its emergency-account mark, role activations and revoked OAuth
  grants. A migration removes the rows left by accounts deleted earlier.
- Module `auth`: the export of a person's data includes their language, time zone and last sign-in, and says for each
  sign-in provider link whether they made it themselves.
- Module `auth`: the job that sends an invitation reads the newest data and is retried after a temporary database error;
  such an error no longer looks like an invalid invitation.
- Module `auth`: accepting one invitation twice at the same time keeps the plan's member count right.
- Module `auth`: guardrails cached in memory are dropped as soon as they change on the same server.
- Module `auth`: a sign-in provider's default role and SCIM group mappings no longer give roles at a deactivated unit
  (`403 org_frozen` when saving), as when a role is given by hand.
