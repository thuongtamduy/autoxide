- Tenant export download links compare the token hash in constant time and are refused while the tenant is suspended
  (`403 tenant_suspended`) or after it was deleted or merged (`404`).
