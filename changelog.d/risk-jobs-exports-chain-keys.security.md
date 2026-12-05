- Audit chain: a retired chain key records the last sequence number it protected (`kernel_data_keys.retired_sequence`,
  migration `k0011_data_key_retired_sequence`); entries or a chain head signed with a retired key past that point are
  reported as tampering, so a leaked old key can no longer extend the chain. The retirement and that number are
  sealed into the wrapped key: editing them in the database makes the key unreadable. `DataKeys::retire` / `rotate` take the
  last sequence (`unstable::security`).
- `autoxide doctor` and `audit.verify_anchors` read the latest checkpoint before opening their snapshot and only
  compare checkpoints that existed then: a checkpoint published while the check runs is no longer reported as a cut
  chain.
