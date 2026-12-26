- Event `privacy.consent_recorded`: `after.consent_remains` is `true` when only one party's answer was withdrawn and the consent
  still counts; `autoxide_privacy::api::withdrawal` and `subject_withdrawal` then return `None`.
