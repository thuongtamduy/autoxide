- Module `newsletter`: recording subscriptions in the consent ledger reads the latest committed state, so a
  lagging read replica can no longer record a consent that was just withdrawn.
- Module `forms`: the retention clean-up reads each form's retention period from the latest committed state,
  so a lagging read replica can no longer delete submissions under a shorter, older period.
