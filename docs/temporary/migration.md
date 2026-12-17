# Migration preparation

This working reference records gates for replacing the existing scheduler.
Rustward's synthetic tests cover the application side. Verify the deployment
and cutover status in the deployment repository.

| Gate | Work and exit evidence |
| --- | --- |
| Workload review | Review a sanitized export of all live tasks and schedules, including maintenance tasks. Verify representative manual tasks, typed inputs, pinned dependencies, protected secret references, and SSH host checks. Check Vault or SSH agent use where a workload needs it. Use the [synthetic cases](acceptance.md) to verify execution behavior. |
| Deployment rehearsal | Verify the release, native service account, private proxy, firewall, metrics and service log collection, and native SSH access on an isolated server. Prove backup, isolated restore, and release rollback, including review of queued runs restored from an older backup. Check alert delivery and independent backup freshness monitoring. |
| Pilot and cutover with administrator approval | Refresh the export and review changes. Pilot harmless tasks. Record manual and scheduled results, schedule gaps, alert delivery, resource measurements, rollback evidence, and administrator acceptance. |

Preserve the current scheduler state and a usable rollback path. Before enabling
each new schedule, disable its old owner. During rollback, pause scheduling and
dispatch. Compare active and queued runs with local and external evidence.
Record what is known, what remains uncertain and what action is needed
before you restore the old owner. Keep the old scheduler and its database
until acceptance. Keep a shared database service if other applications still use it.

Check the native service account's SSH routes. Limit any source-network
exception to its intended network.

Transfer operating procedures and evidence to the deployment repository.
Remove this reference after migration acceptance or explicit cancellation.
Live access, migration, and deployment require separate authorization under
[Gravity](../GRAVITY.md#release-and-production-boundaries).
