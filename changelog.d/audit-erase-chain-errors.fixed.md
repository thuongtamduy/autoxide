- Module `audit`: deleting a tenant whose audit log does not verify (a changed entry, a cut-back chain, a changed
  outside checkpoint) now answers `409 audit.chain_broken` with what the operator must check, instead of
  `500 internal_error`; an audit checkpoint store that cannot be read or written answers `503 audit.anchor_unavailable`.
  Nothing is deleted in either case.
