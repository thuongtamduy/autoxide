- Kernel record sharing: granting a share now checks the caller's scope and the receiving organization unit on the
  latest committed data, never on a lagging read replica (`DATABASE_READ_URL`). Before, someone whose unit had just been
  moved out of their branch could still share its records until the replica caught up.
