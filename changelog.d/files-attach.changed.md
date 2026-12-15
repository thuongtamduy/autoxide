- Module `files`: when a user account is deleted, the files that user uploaded and that are attached to a record of
  another module are kept for the record's owner, with `owner_id` cleared (`null`); their other files are deleted as
  before. `owner_id` of a file and of the `files.*` event payloads, and `expires_at` of a share link, can now be `null`.
