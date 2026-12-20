- Kernel: every page of an offline-sync change feed carries `pagination.resume_cursor`, also an empty page; keep it for
  the next sync. A first call without `cursor` now also returns deletion marks for records whose share to you ended
  within the retention period (except its oldest hour, which the list you just loaded already reflects), so a share
  that ends between loading the list and the first sync still reaches the device. The feed reads ended shares through
  an index per recipient.
