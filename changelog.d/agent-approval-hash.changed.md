- Approval requests and approvals created before this version no longer match: the request hash now covers the full
  request path. After upgrading, an agent whose command was waiting for approval (or already approved but not yet
  used) sends the command again to get a new approval request.
