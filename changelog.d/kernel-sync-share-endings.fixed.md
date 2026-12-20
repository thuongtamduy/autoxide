- Kernel: offline sync tells a device to drop a record when the share that let its user read it ends — revoked,
  expired, withdrawn with temporary access, or the record deleted. A revoked share is kept as ended
  (`kernel_shares.ended_at`, migration `m0008_share_lifecycle`) until the sync retention period passes.
