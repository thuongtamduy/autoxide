- An approval request is always checked against the reach of the AI agent that asked, also when several read replicas
  lag differently: the request and the reach are read together.
- The `details` of an approval request write every invisible or direction-changing character (Unicode
  `Default_Ignorable_Code_Point` and `Bidi_Control`) as `\uXXXX`, so a value cannot look like another one to the person
  who decides.
- An AI agent's approved command runs only while the person who approved it could still approve it: once their account is
  locked or deleted, or they lost a permission the command needs, it answers 409 `kernel.approval_approver_revoked` and
  the agent asks again.
