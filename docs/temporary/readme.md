# Temporary documentation

Use these references for active development, verification, and migration.
[Agent instructions](../../AGENTS.md#documentation) define the retention rules.
The [project overview](../../README.md#documentation) lists permanent documents.

| Reference | What it still owns | Remove when |
| --- | --- | --- |
| [Requirements](requirements.md) | Requirement IDs, remaining proposals, and verification gates | Map each retained ID to its rule or maintained test. Give open work an owner and move deployment gates to the deployment repository. Keep accepted policy in Gravity. |
| [Prepared runtimes](runtime.md) | Manifest authoring and retirement instructions | Tested manifest examples and verifier tests cover the supported formats. The deployment repository owns preparation, retention, retirement, and cleanup of legacy work directories. |
| [Per-run credentials](run-credentials.md) | Selected systemd credential storage, per-run delivery, and SSH acceptance tests | Transfer the accepted contract, tests, and deployment checks as described in the plan. |
| [Git repositories for tasks](task-repositories.md) | Implementation limits, repository tests, and deployment checks | Transfer accepted rules and tests to their owners as described in the plan. |
| [SQLite maintenance](sqlite-maintenance.md) | Implemented administration and release checks | Transfer to the deployment runbook and release suite. Keep policy in Gravity and behavior in Architecture. |
| [Operational contracts](operations.md) | Local control, schedule gaps, private web access, retention, restore, and monitoring | The service command contract has a maintained reference. The deployment runbook has verified procedures for Nginx, restore, monitoring, and alerts. Keep lasting policy in Gravity. |
| [Acceptance suite](acceptance.md) | A01–A10 criteria, evidence, and failure handling | The runnable suite and its tests cover the required pass evidence and inspection steps. Transfer any host-specific verification to a work item and keep evidence in retained artifacts. |
| [Migration](migration.md) | Open deployment, workload review, and cutover gates | The deployment repository owns the migration procedure and records. Record acceptance or cancellation before removing this reference. |

Remove this index when its last reference is retired. Keep accepted rules and
contracts in force during every transfer.
