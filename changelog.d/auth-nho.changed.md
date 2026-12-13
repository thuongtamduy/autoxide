- Module `auth`: `PUT /users/{id}/memberships` refuses to add or change a membership at a unit that is not active
  (archived, suspended) with 403 `org_frozen`; keeping or removing one there still works.
