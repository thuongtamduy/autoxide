- Module `shipping`: a COD statement imported under one carrier account only settles shipments booked
  through that account, like carrier webhooks; it could settle another seller's shipments with the same
  carrier.
- Module `shipping`: `PUT /api/v1/shipping/shipments/{id}/status` (and the MCP tool `update_status`) no
  longer set `cancelled` (use the cancel endpoint, which cancels at the carrier and needs approval when an
  agent calls it; `shipping.use_cancel`) nor move a carrier shipment that is not booked yet
  (`shipping.carrier_managed_status`).
