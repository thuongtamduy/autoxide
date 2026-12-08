- Module `newsletter`: recording subscriptions in the consent ledger reads the latest committed state, so a
  lagging read replica can no longer record a consent that was just withdrawn.
- Module `forms`: the retention clean-up reads each form's retention period from the latest committed state,
  so a lagging read replica can no longer delete submissions under a shorter, older period.
- Module `newsletter`: a subscriber who unsubscribes, or withdraws consent in `compliance`, while their subscription
  is being recorded in the consent ledger no longer leaves a consent in force there; the next sync withdraws it.
- Module `forms`: changing the status of a submission or deleting it checks `forms.review` with the write rule at
  the form's unit, inside the transaction: a frozen unit refuses it with `org_frozen` (reading still works).
