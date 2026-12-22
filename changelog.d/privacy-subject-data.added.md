- People without an account (form senders, newsletter readers, guest buyers): a module that keeps their data by email
  address, phone number or person record contributes the new stable contract `autoxide_kernel::privacy::SubjectData`
  (`DormantContext::subject_data` while turned off). Exporting or erasing such a person now reaches every module.
- Stable contract `autoxide_kernel::privacy::SubjectConsents`, provided by `privacy`: read the notice in use, record and
  ask the consent of a person without an account, and get the withdrawal token for the mails sent to them.
- Event `privacy.subject_data_exported`: everything held about a person without an account was exported.
