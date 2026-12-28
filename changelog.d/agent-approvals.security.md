- An approval request is always checked against the reach of the AI agent that asked, also when several read replicas
  lag differently: the request and the reach are read together. The organization tree is read from the primary when someone
  decides and when the agent uses the approval (also to bound what the command reaches), so a unit just moved to another
  branch is judged by its new branch.
- The `details` of an approval request write every invisible or direction-changing character (Unicode
  `Default_Ignorable_Code_Point` and `Bidi_Control`) as `\uXXXX`, so a value cannot look like another one to the person
  who decides.
- An AI agent's approved command runs only while the person who approved it could still approve it: once their account is
  locked or deleted, or they lost a permission the command needs, it answers 409 `kernel.approval_approver_revoked`, the
  approval expires, and the agent asks again.
