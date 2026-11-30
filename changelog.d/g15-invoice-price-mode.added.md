- Module `invoices`: a document line can set its own price mode (`lines[].prices_include_tax`, empty: the
  document's), so one invoice can mix tax-inclusive and tax-exclusive prices, and a line of a sales document can
  carry the tax its selling module already computed (`lines[].fixed_tax`), kept when it is within one minor unit of
  the tax computed on the invoice's tax date. Document lines now return both fields.
