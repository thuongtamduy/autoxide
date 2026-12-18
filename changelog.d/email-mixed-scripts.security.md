- Email addresses whose label mixes writing systems (a Cyrillic `а` inside a Latin word, in the local part or the
  domain, `xn--` form included) are refused with the field code `email_mixed_scripts` (Unicode UTS #39, "Highly
  Restrictive": Latin with Japanese, Korean or Chinese stays allowed), so an address cannot pass for another one. A
  local part outside ASCII must also be unchanged by NFKC, so mathematical, fullwidth or letterlike look-alikes (`𝐚`,
  `ｐ`, `ℓ`) are refused.
