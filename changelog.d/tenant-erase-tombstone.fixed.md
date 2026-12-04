- Erasing a tenant no longer marks it `deleted` when someone resumed it while its files were being deleted: the
  erasure answers 409 `tenant_not_suspended`; suspend it and erase it again to finish.
