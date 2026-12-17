# Per-run credentials for Ansible playbooks

**Status:** Implemented for one named file per task. The administrator
selected `host+tpm2` for the Vault password on powerbauer. The deployment
owner still needs to rehearse the named credential with the actual service
account and pinned Ansible runtime.

## Storage and delivery decision

Store each credential as a named encrypted file outside Rustward state, work,
logs, and backups. Provision it with `systemd-creds encrypt`, specify
`--with-key=host+tpm2`, select the Rustward service account with `--uid=`,
and embed the credential name with `--name=`. For the first playbook, use
`bender-vault-password`. Keep the source directory under administrator control.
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

A trusted task definition declares the credential name. At unit startup,
systemd delivers the current password as a read-only file. The prepared
wrapper supplies its path to `ansible-playbook --vault-password-file`.
Keep the executor generic. The workload owns Ansible arguments, inventory,
and SSH host policy. See [requirement N08](requirements.md) and the
[execution boundaries](../ARCHITECTURE.md).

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

1. **Definition and admission.** Add an optional protected-file reference to
   the task schema. Validate its syntax and length without contacting the
   provider. Include the name and delivery type in the normalized task
   revision and admitted snapshot. Preserve existing revision hashes for
   unchanged definitions and read older snapshots as having no credential.
   Manual and scheduled requests cannot select or override a reference, a
   provider, or a destination path. See [admission](../../src/admission.rs).
2. **Dispatch.** Read the name from the admitted snapshot. Check the current
   service policy for this task and map the allowed name to an explicit
   absolute path in the administrator's encrypted credential directory.
   Check that the source is regular, root-owned, and protected against
   replacement by the service UID. Give the transient unit a private
   `RuntimeDirectory` under `/run/user/<uid>` with a name derived from the
   run ID. See [unit creation](../../src/systemd/mod.rs).
3. **Launcher.** Verify the unit directory supplied by systemd matches the
   controller's expected path. Create the mode 0400 destination exclusively.
   Run the prepared runtime's `bin/systemd-creds --user decrypt` with the
   embedded name check. Its standard output goes directly to the file. Start
   the workload only after successful decryption, with the clean profile and
   the path in `RUSTWARD_CREDENTIAL_FILE`. The Debian 13 user-manager test of
   direct `LoadCredentialEncrypted` returned status 243. The unprivileged
   command uses systemd's credential service so the host key stays root-only.
   See the [launcher](../../src/launcher.rs).
4. **Failure and cleanup.** Unit start can precede credential delivery.
   Record a bounded diagnostic if preparation fails and preserve
   existing timeout and cancellation decisions. Systemd owns the plaintext
   file and its lifetime. After restart, compare the unit with the run
   record. Confirm that the private credential directory is gone before
   releasing the execution slot. Keep dispatch blocked if local cleanup
   is uncertain. Follow the rules for review of external work.
   See [stopping](../../src/dispatch/stopping.rs) and
   [completion](../../src/dispatch/evidence.rs).

## Execution boundary

Per-run delivery limits which run Rustward gives the path to and how long the
file exists. Tasks share one execution UID. Another process with that UID can
read an accessible file or use an agent socket while it exists. Trusted task
code can copy a secret or print it to captured output. Assess which encrypted files that UID can read
and request systemd to decrypt outside the declared run.
Isolation between mutually untrusted tasks would require separate execution
identities or an equivalent boundary.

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
