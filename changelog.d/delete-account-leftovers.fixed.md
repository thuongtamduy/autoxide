- Module `auth`: deleting an account also deletes the invitations that person accepted or that were sent to their verified
  email, and their view-as consent codes, and ends open view-as sessions on or by them. They used to stay until cleanup
  (an invitation, with email and name, up to 90 days after it expired).
