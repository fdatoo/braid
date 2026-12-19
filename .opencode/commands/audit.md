---
description: Independently audit milestone completeness and design compliance
agent: orchestrator
---

Conduct an independent engineering audit of $ARGUMENTS.

Evaluate actual implementation against the accepted design,
Linear acceptance criteria, architectural invariants, ledger
requirements, and milestone exit gates.

Do not assume that completed issues, existing documentation,
or passing tests establish completeness.

Use independent reviewer agents where useful.

Examine:

- Missing or partially implemented requirements.
- Architectural deviations.
- Correctness and reliability concerns.
- Missing or inadequate verification.
- Unimplemented or ineffective quality gates.
- Performance budget compliance.
- UI fidelity and accessibility.
- Technical debt that materially threatens delivery.

Provide concrete evidence for findings.

Classify findings by severity, identify affected requirements,
and recommend remediation.

Conclude with an assessment of whether the milestone is
ready for acceptance.

Do not modify the implementation or Linear during this audit.
