- Module `invoices`: a decrease adjustment reaches the e-invoice provider with negative amounts, so the provider records
  it as a decrease; an invoice can be adjusted more than once, with decrease adjustments together capped at the original plus its
  increase adjustments (`invoices.adjustment_exceeds_original`); a document sent through an e-invoice provider can only
  be adjusted or replaced once the tax authority has answered (`invoices.correction_pending` before that, a temporary
  error); the retention date counts from the day the document is
  actually issued, not from an earlier `issue_date`.
