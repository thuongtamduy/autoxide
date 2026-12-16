- Work that runs later as a person goes through one check (`PrincipalSnapshot::recheck`): bulk imports before each
  batch, mails sent on someone's behalf when sent, and a unit's webhook owner on each event. A revoked API key or
  OAuth grant (`credential_revoked`), an account deleted or locked (`access_revoked`), or a lost importer permission
  (`permission_revoked`) stops the import before the next batch and fails the mail (its `failure` was
  `mail.attachment_unavailable`). A webhook owner snapshot taken by someone who entered from another tenant now pauses
  the endpoint (`owner_unavailable`). A server where no module publishes `Authenticator` refuses this work, and
  callers who entered from another tenant (delegation, support, platform staff) can no longer start a bulk import
  (`403 access_revoked`).
