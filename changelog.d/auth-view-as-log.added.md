- Module `auth`: every request of a view-as session is in the request log under `view_session_id`
  (`GET /api/v1/kernel/devtools/requests?view_session_id=…`) and answers with the header `Autoxide-View-As: <session>`;
  the security mail to the viewed person names the session.
