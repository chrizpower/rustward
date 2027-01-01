# Prepared runtimes

External preparation publishes fixed code and dependencies. Admission pins a
runtime ID. Dispatch verifies that selection and uses its admitted absolute
paths. See [Gravity P03](../GRAVITY.md#p03-prepare-fixed-runtimes-outside-execution).
The user accepted content-addressed manifests, separate preparation ownership,
and preserved task paths on 2026-11-09.

## Manifest, identity, and limits

A catalog contains `<runtime-id>/runtime.toml` for each externally prepared
runtime. The manifest has version 1, an optional `host` digest, a `directories`
list, and a `files` table. The controller requires host. The low-level verifier
keeps old manifests valid. See [host manifests](#host-manifest).

```toml
version = 1
directories = ["bin"]

[files."bin/task"]
sha256 = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"
executable = true
```

This illustrates the schema. The hash is for the single byte `x`, not a usable
program. Preparation must supply actual file hashes and executable content.
Every non-root folder, including empty folders, must be listed. Each file has a
lowercase 64-character SHA-256 and an optional executable boolean, default false.
The manifest itself is excluded from the file list to avoid a hash cycle. Files
must be nonempty as a set. Zero-byte files are permitted. Unknown fields,
duplicate keys/folders, invalid hashes, file/folder collisions, missing parent
folders, and entries named runtime.toml at the root are rejected.

Entry paths use normal relative UTF-8 components with `/`. Empty components,
absolute paths, dot components, backslashes, and NUL are rejected. Runtime paths
are not task IDs. Package filenames can contain uppercase letters, underscores,
and dots. No symlinks, sockets, devices, or FIFOs are accepted.

`runtime::manifest_id(source)` applies defaults, sorts directories and file keys,
and serializes sorted-key JSON. Hash the exact bytes `rustward-runtime-v1`
followed by that JSON with SHA-256. The lowercase digest is the runtime ID.
Comments, formatting, and declaration order do not change it. File content,
executable flags, paths, folders, and host when present participate. An absent
host is omitted from normalized JSON, preserving existing runtime IDs. There is no ID field in the
manifest. Publish the manifest and tree under that ID after preparation finishes.

`runtime::Limits` bounds parsing and traversal. Defaults are 16 MiB manifest
bytes, 100,000 entries including the manifest, 4 GiB total file content, 64 path
components, and 4096 bytes per relative path. Hashing uses a 64 KiB buffer. The
caller can supply other finite limits. This does not change service TOML.

Existing stored runtime IDs, task snapshots, and fingerprints are never rewritten.
An opaque legacy ID that is not a manifest digest fails verification explicitly.
A missing or changed runtime never resolves to a newer runtime. Removing a
referenced runtime violates retention. Detection before launch records Failure.

## Ownership and preparation trust

`Catalog::open(path, Protection, Limits)` requires an absolute normal catalog path.
Protection names preparation and execution UIDs. They must differ, and execution
UID 0 is rejected. Runtime files and folders belong to the preparation UID. All
ancestors belong to that UID or root and cannot be writable by other users.
Kernel `openat2` rejects symlinks in every path component. Catalog roots are
checked again during verification. Held descriptors are compared with current
paths to detect observed replacement.

Group/other write bits, set-ID bits, sticky bits inside a runtime, and file
capability attributes are rejected. Files and directories must provide the
required group/other read and execute access. A non-executable manifest entry
cannot have executable mode bits. These rules also reject effective ACL write
access through the [Linux ACL permission mask](https://man7.org/linux/man-pages/man5/acl.5.html).
Traversal checks every entry, rejects
unlisted content, streams file hashes, and checks observed metadata changes.
The manifest is checked again after traversal.

The actual execution user must have no [capabilities](https://man7.org/linux/man-pages/man7/capabilities.7.html)
that bypass filesystem ownership or access checks. Host verification must establish
that condition. A nonzero UID alone is insufficient.

The trusted preparation user can still change owned files. It must never modify
or replace published runtimes and must retain selections referenced by queued
or active runs. Verification is not an atomic filesystem snapshot or a defense
against that trusted user. No runtime deletion or preparation tool is added.

Verification is synchronous filesystem I/O and has no fixed latency guarantee.
The controller performs it in a preparation worker, separate from emergency
stopping.

The preparer must supply a complete fixed dependency selection. Manifest checks
cannot discover arbitrary interpreters, dynamic libraries, imports, subprocesses,
or network dependencies. The [controller](../ARCHITECTURE.md#prepared-runtimes) adds pinned host manifests and a controlled
environment.

## Task paths and writable directories

For a program in a prepared runtime, `executable` keeps its admitted absolute
path and must identify a listed executable file. For a
[shared Python environment](../ARCHITECTURE.md#shared-python-environments),
it names a file in the selected version's `bin` directory.

The `working_directory` field keeps its admitted absolute path to the runtime
root or a listed folder. A [repository task](task-repositories.md) instead
uses the Git checkout or a directory inside it. Rustward preserves the
admitted paths and arguments. Selecting another runtime path requires a new
task definition. Each admitted run keeps its original task snapshot.

`WorkRoot::open(path)` takes a separate private directory owned by the service
user with mode 0700. Ancestors must belong to the service user or root. Writable
ancestors require the sticky bit. Kernel path resolution rejects symlinks.
`create(&run_id)` exclusively creates a 0700 folder, synchronizes it and its
parent, and returns WorkDirectory. Existing files, folders, and symlinks are
never reused. `check` rejects changed ownership, permissions, or directory
identity. Root and child replacement are detected. Setup failure can leave
partial evidence. Dropping a handle never deletes data.

The writable run directory is outside the catalog and separate from the
working directory. During launch, the service grants a temporary ACL to the
workload UID. The per-run mount namespace hides other run directories. Revoke
the ACL after local cleanup. Age-based retention removes writable
run directories for eligible runs. During dispatch, storage errors in these
directories set the shared failure gate.
Invalid or reused paths record a definite pre-launch failure.

## Linux host preparation

Use three separate non-login accounts for preparation, service and workloads.
Give only the service account access to private state, output, control sockets,
encrypted task sources and cgroup delegation. Keep private preparation files
inaccessible to both other accounts. Give the workload read access to prepared
code and traversal to published checkouts. Place roots outside private scratch
mounts. Use a dedicated workload group whose numeric ID equals the workload
UID. Grant no supplementary groups. Concurrency changes require no new UID.

At boot, a host administrator prepares a root-owned `/run/rustward` on tmpfs.
Create a child user namespace as the unprivileged service account. From
the parent namespace, map the workload ID to itself, one entry in each of
`uid_map` and `gid_map`. Permit clearing supplementary groups. Bind the user
namespace handle at `/run/rustward/workload` before the creator exits.
Write the decimal ID to root-owned `/run/rustward/workload-id`. Prevent
non-root changes to the namespace binding, file and parents. Create the
service-owned `credentials` directory with mode 0700 below that root for
native file delivery.

Require Linux with Landlock ABI 6 or later, private proc mounts, PID, IPC,
mount and user namespaces, and POSIX ACLs on work storage. Keep a complete
read-only proc mount available under a root-private directory if the container
masks proc entries. Require writable private tmpfs mounts for /tmp and
/dev/shm and a usable /dev/null. Startup tests namespace setup, access grants,
write permissions and revocation. Only trusted host preparation may change
these bindings. The workload can use the network and read public host files.
This configuration does not provide a general sandbox for hostile code.

For native supervision, delegate one unified cgroup v2 subtree to the service.
Enable cpu, memory and pids at the parent. Place Rustward in a separate service
leaf. Permit it to create sibling run groups, write membership at the common
ancestor, set limits, signal members and use cgroup.kill. Keep ancestors
outside its control. Require pidfds. Startup tests joining and terminating a
disposable child and removing the group. Budget two launcher processes in
addition to the program and its descendants. Preserve service capacity. The
[guest setup](../../acceptance/isolation.py) and [delegation test](../../acceptance/dual.py)
are disposable examples. The deployment repository owns host provisioning.

## Pre-launch checks

The controller verifies the selected runtime, host manifest, and writable run
directory before launch. Failure records a fixed diagnostic and no-start
cleanup. Work-storage failure also closes admission and dispatch. The launch
permit is used once, and the execution slot remains held until output handling
finishes. [Dispatch tests](../../tests/dispatch.rs) cover failure outcomes,
retained admission identity, and recovery without another start.

## Host manifest

Version 2 separates workload identity from the systemd launcher. Omit
`launcher` and use the hash prefix `rustward-host-v2`. List all workload
dependencies in `files`. The systemd supervisor verifies a separate version 1
`systemd.toml` under the same protected host catalog. Native execution
checks the workload files without a launcher. For old version 1 manifests it
skips the launcher entry and keeps the original manifest ID.

Runtime version 1 manifests can include `host = "<host-id>"`. It participates in
the runtime hash. When absent, serialization omits it, so existing runtime IDs
stay unchanged. The low-level runtime verifier still accepts old manifests.
The controller requires a host reference. It never chooses another runtime or
host when verification fails. Admission snapshots and permanent request
fingerprints are unchanged. Catalog relocation does not rewrite admitted paths
or history. A moved command requires a new definition for future admissions.

A host catalog contains `<host-id>.toml`. Example schema:

```toml
version = 1
launcher = "/opt/rustward/rustward-exec"

[files."/opt/rustward/rustward-exec"]
sha256 = "<64 lowercase hexadecimal characters>"
executable = true

[files."/usr/lib/example/libexample.so"]
sha256 = "<64 lowercase hexadecimal characters>"

[links]
"/lib" = "usr/lib"
```

This is an illustrative schema, not a usable manifest. Pin actual hashes for the
Rustward launcher, its loader and libraries, task interpreters, and every other
host dependency used outside the runtime. The launcher must be a pinned
executable that implements the protocol below. A file's executable flag defaults
to false and must agree with its modes. Unknown fields are rejected.

`runtime::host::manifest_id` hashes `rustward-host-v1` followed by sorted-key
normalized JSON. All manifest fields, absolute file paths, hashes, executable
flags, launcher path, and link targets participate. Catalog location does not.
Limits reuse runtime::Limits: by default 16 MiB manifest, 100,000 entries including
the manifest, 4 GiB declared content, 64 path components, and 4096 path bytes.

Host file paths are normal absolute UTF-8 paths. Manifest files and catalog
ancestors cannot use symlinks. Host dependencies can use explicitly pinned
symlinks because Linux loader and interpreter paths commonly use them. Each
link records its exact raw target. Resolution uses only declared links, rejects
cycles and more than 32 links, and must lead to declared content. A directory
alias can reach that content through another declared child link. Undeclared
links, special files, unsafe modes, and capabilities are rejected. Declared files,
links, and their ancestors must be protected from the execution user. Host
files/links can belong to root or the preparation UID. Catalog files belong to
the preparation UID. Runtime trees retain their stricter no-symlink rule.

Verification hashes declared files, checks ownership and modes, rechecks links,
checks observed file replacement/change, and rereads the manifest and catalog.
The controller verifies runtime and host before setup and again after capture
setup. All hashing and setup run outside the main polling and emergency paths.
Rustward also checks the protected root for run output and the writable run
directory before use.

The preparer must supply complete dependencies and the correct launcher. Hashes
do not establish a binary's behavior or discover arbitrary imports, subprocesses,
or network dependencies. Published runtime trees must remain fixed while queued
or active runs reference them. Host dependencies must remain fixed while active
runs use them. An operating-system update must wait for those runs. A queued run
whose host selection no longer matches fails before launch. Verification is not
an atomic snapshot against a trusted preparer that changes files concurrently.
The deployment repository owns preparation and publication.

### Provision shared Python environments

Use the [administrator commands](../ARCHITECTURE.md#shared-python-environments)
with trusted, stable files. `host-manifest` runs the selected interpreter in
isolated mode without site initialization to locate its standard library.
It reads executable script headers, includes `/bin/sh` for pip wrappers and
uses `/usr/bin/ldd` for ELF files. It records link targets and the resolved
files. A missing file, missing launcher or unresolved library stops generation.
Redirect output to a new candidate file outside the published catalog.

For example, a task that starts a separate report program needs that program
and its dependencies. Keep the additional paths in the provisioning command.

```sh
rustward python-environment host-manifest /usr/bin/python3 \
  /opt/tools/report /opt/templates/report.txt > candidate.toml
```

Review the result and include other workload dependencies before calculating
the host ID. Version 2 keeps the systemd launcher separate. Host verification
still checks the published files at launch. Neither the ID calculation nor
`ensure` checks the host catalog. A change to the host ID also requires a
prepared runtime that uses it. Drain runs that need the old host files first.

Use `ensure` with the previous inputs to roll back. The same command prepares
a version on first use. Its JSON result has these meanings.

| Selection | `changed` | `created` |
| --- | --- | --- |
| Active match verified | false | false |
| Retained match verified and activated | true | false |
| New version prepared, verified and activated | true | true |

`prepare` always creates a version and prints its ID. `inspect` lists ready
versions and the active ID. It does not verify the installed files.
Use `activate` for manual rollback, including versions without fingerprints.

```sh
rustward python-environment inspect "$catalog" "$execution_uid" operations
rustward python-environment activate "$catalog" "$execution_uid" operations "$version"
```

The preparation account serializes changes per environment. The manifest
covers the fingerprint file. Requirement order, hash order, comments and
whitespace between fields do not change the fingerprint. The locked hashes
identify the permitted wheels. Pip checks the wheel bytes when installing.
An interrupted preparation can leave an unpublished directory. Keep all
published versions and their original paths.

## Verification and open work

Synthetic tests cover manifest normalization, protected paths, command paths,
selection changes between admissions, and revalidation before launch. The
[suite](acceptance.md) runs the opt-in runtime permission test and A08 with
pinned A and B selections. Runtime publication, dependency completeness, and
preserving referenced versions remain preparation responsibilities.

### Retire a prepared runtime

Pause dispatch, drain active runs, and stop every service that uses the catalog.
Keep them stopped and suspend publication and restore operations until retirement
finishes. As the service account, run this command for each state database and
each backup you intend to restore:

```sh
rustward state runtime-references /absolute/path/to/state.db
```

Use the path to `state.db` in each installation or backup. The command takes
the maintenance lock for an installation. For a backup it checks the database
against the manifest and reads the sealed copy. It prints a JSON array of distinct
runtime IDs for queued runs, active runs, and unresolved reviews. Keep every
reported runtime and its host manifest. Also keep every runtime selected by a
service startup configuration or rollback procedure. If any inspection fails or
you cannot account for a catalog consumer, stop retirement.

The preparation account can then move unreferenced runtimes out of the catalog.
Keep a rollback copy until you verify the remaining catalog and the service
restart. Apply the same checks before retiring host manifests.

### Existing writable run directories

Age-based retention uses the run record to authorize deletion. For directories
left by older releases after their run records expired, use offline maintenance.
Stop the service and confirm local cleanup and the directory's run ID from
retained evidence before deletion. Keep unknown directories for investigation.
