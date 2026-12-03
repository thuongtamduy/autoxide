- Module `auth`: just-in-time roles. A role with an activation rule (`PUT /api/v1/auth/roles/{id}/activation`) can be
  given as eligible only (`eligible_role_ids` in `PUT /api/v1/auth/users/{id}/memberships`); the user activates it
  with a reason and a recent sign-in (`POST /api/v1/auth/me/role-activations`), for at most the role's minutes and,
  when the rule says so, only after another person approves it in `/api/v1/kernel/approvals`.
- Module `auth`: emergency (break-glass) accounts (`PUT /api/v1/auth/users/{id}/emergency`); each of their sign-ins
  emits `auth.emergency_sign_in`.
- Kernel: modules can raise their own approval requests (`autoxide_kernel::unstable::approvals::raise`), decided with
  the same endpoints and work inbox as the commands of AI agents; the person who asked never decides, and the person
  who decides must have signed in recently.
