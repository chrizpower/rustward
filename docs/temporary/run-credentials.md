# Per-run credentials for Ansible playbooks

**Status:** File and pipe delivery implemented. Host verification remains open. The administrator
selected `host+tpm2` for the Vault password on powerbauer. The deployment
owner still needs to rehearse the named credential with the actual service
account and pinned Ansible runtime.

## Storage and delivery decision

Store each credential as a named encrypted file outside Rustward state, work,
logs, and backups. Provision it with `systemd-creds encrypt`, specify
`--with-key=host+tpm2`, select the Rustward service account with `--uid=`,
and embed the credential name with `--name=`. For the first playbook, use
`bender-vault-password`. Keep the source directory under administrator control.
Provision the protected root before startup. Grant no workload access.
Use root-owned files with the service primary group, mode 0640, one link
and no extended access ACL. Avoid aliases or alternate mounts of the source.
The workload mount namespace masks the source directory.
Rotate by atomically replacing the encrypted file. Revoke future delivery by
removing the file or its authorization. A running workload can retain a value
it has already read. Maintain an independent, protected source for provisioning
a replacement host. [systemd 257 credential encryption](https://www.freedesktop.org/software/systemd/man/257/systemd-creds.html)

On powerbauer, the administrator reported successful encryption and decryption
of a synthetic value with both keys. The probe omitted the embedded name and
reported that the root-only host key at `/var/lib/systemd/credential.secret`
resides on unencrypted media. A disk copy alone lacks the original TPM.
A privileged attacker on the running host can capture a delivered password.

The next powerbauer deployment check is a disposable transient unit under Rustward's
actual systemd user manager. Supply a named, user-scoped synthetic credential
and verify that the unit reads the expected bytes without printing them.

## Workload integration

Set `name` and `delivery` in the task’s `[credential]` table. Both fields are
required. Omit the table if no task credential is needed. For multiple tasks
that use the same password, follow the [shared credential setup](../../README.md#supply-a-credential).
Each run still receives its own file or stream.

```toml
[credential]
name = "bender-vault-password"
delivery = "file"
```

Use `delivery = "stdin"` for one-time delivery. This reserves standard input.
Rustward rejects other delivery values and the old top-level credential
fields. Previously admitted runs keep the delivery method in their snapshots.

For `delivery = "file"`, the file wrapper passes
the path to `ansible-playbook --vault-password-file`. The
[pipe fixture](../../acceptance/fixtures/pipe_ssh.py) starts a fresh SSH
agent and uses an executable Vault password helper to consume stdin. Check
both a wrong host pin and the server-observed public fingerprint. Keep
Ansible arguments, inventory and SSH policy in the workload.

- Confirm the deployed Ansible version, connection plugin, and inventory
  variable that supplies the decrypted key **before the first SSH connection**.
  Rehearse that sequence with a synthetic key. For example, the built-in SSH
  plugin added an in-memory private key option in ansible-core 2.19 that
  requires Ansible's agent support. Verify support in the pinned runtime.
  [Ansible SSH connection options](https://docs.ansible.com/projects/ansible/latest/collections/ansible/builtin/ssh_connection.html)
- If the workload can use its vaulted key, keep SSH key handling in that
  workload. If a task needs Rustward to supply SSH authentication directly,
  review a separate SSH key reference and delivery type. For that extension,
  supervise the agent with the run, load the key through standard input, and
  supply only its socket path. Apply the same cleanup and recovery tests.

## Implementation contract

Use the [shared contracts](../ARCHITECTURE.md#prepared-runtimes).
The provider validates the protected source and requires scoped host+tpm2
encryption. The disposable test runtime substitutes a host-only client and
marks its evidence. Never install that fixture in a production runtime.

For one-time delivery, commit launch intent before requesting decryption.
Deliver one closed stream of 1–4096 bytes on stdin. Refuse empty, oversized
or failed responses and open writers. Do not retry. Restore review must
discard queued pipe runs with uncertain authorization. Resubmit as new runs.

For file delivery, verify that the original private volatile directory is
gone and the private workload mount is no longer in use before release.
Systemd manages the runtime directory. Native removes its own directory.
Check cancellation during preparation and recovery under the recorded owner.
A recipient can copy bytes or write them to captured output. Run trusted
code only. Neither mode prevents a privileged host process from reading data.

## Acceptance evidence

The [credential lifecycle case](../../acceptance/credential_case.py) and
[SSH case](../../acceptance/ssh_inside.py) use a disposable target, a
synthetic Vault password, and a generated SSH key.
Start the combined rehearsal with no inherited agent or preinstalled client
key. Inspect the following outcomes through normal admission and dispatch.

| Case | Required observation |
| --- | --- |
| Vault and remote access | The playbook unlocks the synthetic Vault and makes its first connection to a disposable server using the vaulted key and a pinned host key. Verify an expected remote result. Check that the workload leaves no decrypted key under its retained home or temporary directory. |
| No declaration | Existing tasks and older queued snapshots run with the existing launcher environment and receive no credential file. |
| Lookup failure | Exercise a missing file, revoked authorization, a mismatched embedded name, and a decryption failure. Check the safe reason supported by the available evidence. Check that the program never starts and the service emits no `run_observed_running` event. |
| Workload failure | A retrieved but wrong password fails Vault decryption. A wrong host key fails SSH with strict checking enabled. Neither case produces the expected remote result. |
| Lifetime | Check success, rejected launch, cancellation, timeout, and service restart. During blocked decryption confirm Launching, then restart the controller. Confirm Running for a program that starts and waits. Before a later run starts, verify the old file is absent and any run-owned agent socket is unusable. |
| Rotation and restore | Admit while dispatch is paused, rotate the password, and show that dispatch uses the new value with the original reference. Restore a backup, keep the queued run through restore review, and demonstrate fresh lookup. A revoked reference after restore must prevent launch. |
| Retained data | Scan SQLite including any WAL, run output, service logs, diagnostics, previews, retained work files, and unpacked backup contents for synthetic password and private-key markers. Report paths and pass or fail without printing matches. |

Reuse the [SSH acceptance fixture](../../acceptance/fixtures/ssh_policy.py)
for strict host checking. Its existing client key file would bypass the
vaulted-key test. Run the project checks and the combined playbook rehearsal.
Report the provider, delivery mechanism, observed failures, and deployment
checks still pending. Keep the restore decision in the
[existing restore procedure](operations.md).

## Retirement

Remove this plan after the application tests cover the accepted behavior and
the deployment owner records user-manager delivery, the pinned runtime rehearsal, and any
remaining SSH work. Transfer lasting execution rules to the architecture,
configuration use to the README, and provisioning and go-live checks to the
deployment repository. Keep synthetic regression cases in the acceptance suite.
