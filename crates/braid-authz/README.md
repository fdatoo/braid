# Authorization core

`decide` takes an authenticated `Actor`, a closed `Action`, and a live `Resource`.
Load the resource through its parent and derive its facts on the server. For
example, a ref write needs the branch rule result for that exact actor and
operation. A held push needs an approval matching the exact update, not just
an approval for the session. A job needs a live lease and its trigger's current
principal, not a role from the token claims.

Recheck live authorization at commit or delivery. An internal action such as
`QueueLand` does not authorize the original user request. The queue must still
recheck each entry's originating actor and the domain's landing invariants.
`visible_result` gives missing targets and denied actions on unreadable parents
the same error code. The HTTP edge must give that code one response path.

## Policy questions before wiring

- Section 6 does not define a runner actor or who may create organizations.
  Runner enrollment, runner lease operations and organization creation stay
  denied. Personal and organization-owned repository destinations require
  self and organization-owner access, respectively.
- Sections 6 and 12 name PAT scopes but do not specify one for approving held
  pushes from connected apps. For now approval is personal only. Repository
  creation, import and fork also have no PAT grant. Repository-restricted
  PATs cannot call global search or account feeds; per-item filtering alone
  would need to enforce their repository restrictions for those calls.
- Section 6 grants jump to maintainers; §8 says policy decides who may jump.
  The core requires both rather than letting policy elevate members. Confirm
  whether ownership alone should allow a demoted member to remove an entry.
- Section 9 does not enumerate job permission names or the full
  `(tier, trigger, definition source)` table. This core accepts `repo:read`
  for same-repository fetch and `release:asset:write` for a protected job
  uploading to its own repository, with both live allowlists required. Other
  job actions and cross-repository use stay denied. The pipeline policy must
  supply the more specific tier and trigger limits.
- The design does not give readers explicit access to job logs, artifacts,
  or session transcripts. Those require membership here. Confirm exposure
  along with the public queue view and any broader powers over another
  member's session. Deploy-key LFS access and session LFS uploads stay denied
  until their transfer-credential policies are defined.

The route macro, protocol verb mapping, credential verification, policy
matching and transport-level indistinguishability tests are outside this core.
