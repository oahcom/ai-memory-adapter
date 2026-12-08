# Pull Request

## Carrier Registration

Concern: <registered concern ID>
Carrier-Role: <CANONICAL | SUBORDINATE | FOLLOWUP>
Carrier-PR: <this PR number>
Protocol-Parent: <registered parent PR number or N/A>
Previous-Carrier: <closed unmerged PR number or N/A>
Delta-Evidence: <concrete evidence describing at least 30 characters of incremental change>

## Scope

Describe the exact scope of this PR.

## Evidence

List relevant tests, CI runs, protocol references, and implementation evidence.

## Compatibility

Describe whether this PR changes an existing contract, workflow, or Required Check.

## Governance

- [ ] Concern exists in `docs/governance/carrier-registry.json`.
- [ ] Carrier-Role is allowed for this concern.
- [ ] Carrier-PR matches this PR number.
- [ ] Protocol-Parent is correct when Carrier-Role is SUBORDINATE.
- [ ] Previous-Carrier and Delta-Evidence are provided when Carrier-Role is FOLLOWUP.
- [ ] No retired or pending-close PR is being revived.
- [ ] Existing Required Checks retain their existing semantics.
- [ ] This PR does not grant additional workflow write permissions.
- [ ] Registry and workflow changes have the required trusted maintainer review.
- [ ] Original design intent & boundary contracts verified (explain if intentionally altered): <!-- N/A or explanation -->
