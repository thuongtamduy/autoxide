- Module `invoices`: for goods under excise tax a document line now shows the VAT base the law sets (Law on VAT
  48/2024/QH15, Article 7.1): `net` includes the excise tax, `tax` is the VAT only, and the new field `excise` gives the
  excise tax inside `net`; the VAT summary counts VAT only, the e-invoice carries the same amounts, and issuing credits
  `tax.excise_payable` with the excise tax instead of adding it to `tax.vat_output` (orders that book their own sales
  are not changed). The total to pay is unchanged.
  Documents issued before this change keep their stored amounts (their `excise` reads as zero). Module `orders` compares
  an invoice line's VAT plus excise tax with the order line's tax when it flags an invoice that differs from its order.
  A draft created before this change and issued on the same day keeps the old split.
