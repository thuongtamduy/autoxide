- Module `shipping`: a COD statement CSV amount with decimals (`15000.00`) is refused instead of being read
  as 1 500 000; thousands separators (`15.000`, `1,500,000`, spaces) are still accepted.
