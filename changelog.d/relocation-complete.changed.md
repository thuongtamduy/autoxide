- Module `files`: on a split, files go with the records they are attached to. A file only records that go use leaves the
  source tenant with its content, thumbnails and share links; a file both sides use is copied, each tenant with its own
  content; a file attached to nothing that goes stays. Public addresses and share links given out before keep working. A
  file never becomes public because of a split or merge. When the uploader's account does not go, the file has no owner
  at the new tenant. The audit trail of a copied file stays with the source.
- Jobs of a tenant being provisioned wait until it serves, and jobs of a merged tenant are never run.
- Module `notifications`: what a person turned off comes with their account on a split, and the unsubscribe link of a mail
  sent before a split or merge still works, at every tenant that has the account.
  On a merge, a kind of mail turned off at the merged tenant stays off unless the person chose again later at the
  receiving tenant.
