- Modules `customers` and `bookings`: changing a customer, a customer group or its manual members and adjusting
  loyalty points now check the write rule at the record's unit (`org_frozen` when the unit is frozen, depth `own`
  only inside the branch where it is held), as creating already did. A booking reminder reads the latest data and
  is no longer sent for a booking cancelled after the reminder round found it.
