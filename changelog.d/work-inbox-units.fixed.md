- Work inbox: someone who holds a permission in one unit only sees that unit's work without naming `org_id`. A
  `WorkSource` must filter rows by the caller's reach, as its contract says: it is now asked for these callers too.
- Work inbox: approval requests the caller cannot decide (an agent reaching another branch) are no longer shown or
  counted.
- Resending an approved command before anyone approved it no longer locks its `Idempotency-Key` to the refusal.
