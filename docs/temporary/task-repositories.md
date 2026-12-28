# Git repositories for tasks

**Status.** Implemented for private SSH repositories. The administrator
selected fetch at dispatch, one fixed commit per run, read-only checkouts and
support for ordinary Git files. [P03](../GRAVITY.md#p03-prepare-fixed-runtimes-outside-execution)
owns that decision. The [README](../../README.md#run-from-a-private-git-repository)
shows task configuration. [Architecture](../ARCHITECTURE.md#repository-preparation)
describes the systemd socket, source policy and storage layout.

## Operation and limits

- Admission saves the task snapshot, prepared runtime ID, branch, directory
  and source policy digest without network access. If you retry an accepted
  submission, Rustward returns the original run ID. Preparation fails if the
  branch is deleted, access is revoked, the remote is unavailable or the
  files are unsupported. A scheduled occurrence keeps its admitted run.
- A cold fetch creates a private bare repository. Warm fetches update the
  requested tracking ref with an explicit forced refspec. A push after the
  fetch cannot change the observed commit. Overlapping tasks share the bare
  Git objects. A protected manifest binds the source policy, full object ID,
  executable bits and file contents. Readers share a checkout for that
  selection. Their writable run directories are separate.
- Publish only regular tracked blobs. Reject symlinks, submodules, LFS
  pointers, invalid paths, files over 32 MiB, more than 512 MiB of expanded
  file content, and tree listings over 16 MiB. The manifest verifier also
  limits entry count, path length and depth. The socket limits simultaneous
  preparers. Bound pack and staging space with the deployment disk quota.
- Dispatch and publication use independent durable records. Failure after
  publication can leave an unused tree. Failure after the launch intent uses
  the existing recovery and review path. Online cleanup removes eligible
  unused checkouts. After checkout space or quota runs out, retry publication
  once if cleanup removed a tree. This preparation retry uses the same run
  and commit without another fetch. The original time limit still applies.
  Inspect abandoned staging and retired directories offline.
- Track fetch, shared fetch and publication events in the journal. Inspect
  the repository failure reason or pinned commit in run detail. A stable tree
  remains available while later fetches replace or rewind its branch.

Keep the repository root at mode 0750 with the preparation account as
owner and the service group as group. Give the workload UID only search
permission on that directory with a named POSIX ACL entry. Keep the
sources, credentials and cache directories at mode 0700. The workload
must be able to read the published checkouts.

## Activation without systemd

A host socket manager can supply the same interface as the systemd socket.
Listen on the Unix stream socket `<root>/prepare.sock` as root or the
preparation account. Restrict access to the service account with mode 0600.
For each connection, pass the original connected socket as standard input
to this command under the separate non-root preparation account.

```sh
rustward repository-prepare "$root" "$service_uid"
```

The service checks the listener UID. The preparer checks the peer UID
against the service UID. A relay changes the peer credentials and cannot
replace the original socket. The socket carries requests and replies.
Send diagnostics to a separate log.

Limit concurrent requests. Give each preparer and its descendants a separate
cgroup with memory, process and CPU limits. Clear capabilities and set
`no_new_privs`. Keep the checkout quota. The preparer stops its worker on
disconnect, cancellation or the five-minute deadline. The host manager must
also stop remaining descendants after an exit or crash and check that the
group is empty before removal.

The [guest fixture](../../acceptance/repository_activation.py) tests this
interface. Use it only in a disposable Linux guest. Set
`RUSTWARD_TEST_REPOSITORY_CGROUP` in the guest to an empty root-owned
cgroup under `/sys/fs/cgroup` with CPU, memory and PID controllers
available. The [Git case](../../acceptance/repository_case.py) uses the
systemd socket by default. Select `RUSTWARD_TEST_SUPERVISOR=native` for
native task execution with the separate preparation cgroup. The Git case
records both selections in `repositories.json`.

## Verification and handoff

Maintained Rust tests cover branch replacement, reuse, branch deletion and
recreation, unsupported entries, cancellation and cache recovery. The isolated
host case runs a generic reader and Ansible from a synthetic SSH repository.
It changes the branch while queued and active, checks the read-only boundary,
rejects invalid SSH trust and revoked access, and inspects the retained commits.
An 8 MiB tmpfs forces checkout writes to fail while a reader stays active.
The case verifies recovery without another fetch, the retry limit and
the saved cause when no eligible checkout remains.
[Repository tests](../../src/repository/worker/tests.rs) and
[host case](../../acceptance/repository_case.py)

The deployment repository owns production source policies, credential
provisioning, socket and service units, disk quotas and offline maintenance.
Verify its storage limits and restore procedure on the deployment host.
Remove this reference once those procedures and the required acceptance
evidence have owners. Keep lasting contracts in Architecture and Gravity and
keep synthetic regressions in the test suites.
