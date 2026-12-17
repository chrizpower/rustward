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
