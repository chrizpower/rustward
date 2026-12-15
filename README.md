# Rustward

Rustward runs generic commands for one trusted administrator through a
dedicated systemd user manager. Ansible is the first workload. Use the
private web console to submit tasks, inspect definitions and output,
control UTC schedules and review interrupted runs. The service supports
live reload, cancellation, recovery, retention, offline backup and restore,
structured logs and private monitoring.

Validate the synthetic configuration:

```sh
cargo run --locked -- validate examples/rustward.toml
```

Use version 2 TOML service settings and one file per task and schedule.
See the [example](examples/rustward.toml).

To receive [email alerts](docs/ARCHITECTURE.md#email-alerts), set
`[email]` in `rustward.toml` and restart the service.

## Configure tasks and schedules

Keep service settings in `rustward.toml`. Relative storage and definition
paths resolve from that file. Both definition roots must exist. Use lowercase
TOML paths such as `tasks/backup/database.toml` for the task ID
`backup/database`. Keep symlinks, editor backups, and unrelated files out of
the roots. Publish a complete configuration directory, then reload through
`rustward ctl` with `{"command":"reload"}`.
`rustward validate` checks definitions and their references without opening
the state database or running commands.

In **Tasks**, **Run task** submits a task without inputs. For tasks with
inputs, select **Configure and run**, enter values, then select **Run task**.
**Cancel run** stops a queued or active run.

Select a task name to inspect its settings, timing, arguments, and input
schema or submit it there. Select an input reference in **Arguments** to see
its definition.

Use the [example task](examples/tasks/synthetic-report.toml) as a template.
Each argument specifies one literal or references one declared input. An input
takes a string, signed 64-bit integer, or boolean. A referenced input must
be required or have a default. Omit a value to use its default. The service
validates all supplied inputs, including unused inputs. A literal or input
produces one argument with no shell expansion. Use the task program's option
separator where necessary.

A task can request one encrypted credential file. Set the following top-level
field in its task definition:

```toml
credential_file = "bender-vault-password"
```

Use a name of up to 64 lowercase ASCII letters, digits, or hyphens, starting
with a letter. To grant access, provision the encrypted file at
`/etc/rustward/credentials/<task-id>/<name>.cred`. Use root-owned regular
files and directories without symlinks or group or other write access. Give
the service UID read access to the file and search access to its directories.
For powerbauer, provision with `systemd-creds encrypt --with-key=host+tpm2`,
`--uid=<service-account>`, and `--name=<name>`. Keep the plaintext and the
recovery source outside Rustward state and backups. Replace the encrypted
file atomically to rotate it. Remove the file to revoke future delivery.

Rustward retains the name at admission. For credential tasks, include
`bin/systemd-creds` in the prepared runtime, pin its host dependencies, and
enable the host's `systemd-creds.socket`. The execution UID must be authorized
to decrypt its own user-scoped credentials without an interactive prompt.
Use a credential-aware pinned `rustward-exec`. At unit startup it calls
`systemd-creds --user decrypt` and writes directly to a mode 0400 file under
the private systemd runtime directory for the run. The launcher gives the
workload the path in `RUSTWARD_CREDENTIAL_FILE`. For Ansible, pass that path
to `ansible-playbook --vault-password-file`. On setup failure, check the
run's standard error. Systemd removes the directory when the unit stops.

A [schedule](examples/schedules/report-daily.toml) names the exact task ID,
its UTC cron expression, and optional fixed inputs. Use five numeric fields
(minute, hour, day of month, month, day of week). Sunday is 0. Each field
accepts a standalone wildcard, a number, a comma-separated list, or an
ascending inclusive range. Set at least one of the two day fields to `*`.
For example, `0 2 * * 1-5` runs at 02:00 UTC on weekdays. The service skips
missed occurrences.

To migrate a version 1 file, set `version = 2` in the service file and split
task and schedule blocks into their definition roots. Preserve the task ID
in its relative filename, remove the task's inline ID, and keep input IDs.
The [loader tests](tests/layout.rs) verify file limits and validation.

### Run from a private Git repository

Use a repository table in place of the task's `working_directory`. The
executable comes from the admitted runtime or a shared Python environment. The optional
directory is relative to the checkout. For example, a playbook argument of
`site.yml` below selects `playbooks/site.yml`.

```toml
[repository]
source = "operations"
branch = "main"
directory = "playbooks"
```

In the service file, map the source name to the SHA-256 of the exact bytes of
its policy file. Compute it with `sha256sum` after writing the file.

```toml
[repository_sources]
operations = "<64 lowercase hexadecimal characters>"
```

Dispatch fetches the branch over SSH. Open **Details** for the pinned commit.
A force-push can change the next fetch. Existing readers keep their files.
A fetch failure prevents launch, including when a cached checkout exists.
Put output in `RUSTWARD_WORK_DIRECTORY`. Tracked symlinks, submodules and Git
LFS pointers cause preparation to fail. Provision the separate preparation
account and socket before dispatching repository tasks.
[Repository preparation](docs/ARCHITECTURE.md#repository-preparation)

### Share a Python environment

Use `python_environment` with an executable filename in its `bin` directory.
For example, two task definitions can select `operations` and run different
playbooks with the same installed Ansible:

```toml
label = "Apply site configuration"
python_environment = "operations"
executable = "ansible-playbook"
arguments = [{ literal = "site.yml" }]
inputs = []

[repository]
source = "operations"
branch = "main"
directory = "playbooks"
```

Each dispatch still fetches its branch. Prepare and activate the environment
separately with the [operator commands](docs/ARCHITECTURE.md#shared-python-environments).

## Start and control the service

Run as the dedicated non-root account with access to its systemd user manager.
Provision separate runtime and host catalogs and private state, log, and work
directories. The state database's parent and the log and work directories
belong to the service account. Supply absolute catalog and work paths.

```sh
rustward serve rustward.toml main /path/to/runtimes /path/to/hosts /path/to/work "$runtime_id" "$preparation_uid"
printf '%s\n' '{"command":"service_status"}' | rustward ctl main
printf '%s\n' '{"command":"resume"}' | rustward ctl main
```

Use the same service name, UID, and network namespace for `serve` and `ctl`.
The service starts with dispatch paused. An unresolved review can still block
dispatch after resume. SIGTERM, SIGINT, and the `shutdown` command close
admission and dispatch while active runs drain.

For Nginx, append `--web-tcp <ip:port> <public-origin> <proxy-token-file>`
to `rustward serve`. Bind the plain HTTP backend on a private network shared
only with Nginx. Set the browser origin, for example `https://rustward.example`.
Have Nginx authenticate clients, preserve Host and replace
`X-Rustward-Proxy-Token` on every route. Generate the token with
`openssl rand -hex 32` and restrict the file to the service UID.
For a Unix socket use `--web <socket> <https-origin> <proxy-uid>`.

## Documentation

| Document | Purpose |
| --- | --- |
| [Architecture](docs/ARCHITECTURE.md) | System structure, responsibilities, and execution boundaries |
| [Gravity](docs/GRAVITY.md) | Long-term direction, accepted constraints, and decisions |
| [Console design](docs/DESIGN.md) | Interaction, visual style, and accessibility rules for the private web console |
| [Glossary](docs/GLOSSARY.md) | Shared domain definitions |
| [Agent instructions](AGENTS.md) | Repository work and documentation rules |

## Download Linux executables

Download the archive and matching `.sha256` file for your architecture from
[GitHub Releases](https://github.com/chrizpower/rustward/releases). Downloads are public.
Set `arch` to `x86_64` or `aarch64` and run these commands in the download directory:

```sh
arch=aarch64
sha256sum --check "rustward-linux-$arch.tar.gz.sha256"
tar -xzf "rustward-linux-$arch.tar.gz"
```

Each archive contains `rustward`, `rustward-exec`, `LICENSE`, and `BUILD-INFO.json`.
Both executables report the packaged version with `--version`.

The [Linux build workflow](.github/workflows/linux-builds.yml) checks the project
and browser console and builds both Linux architectures on the Debian 13 baseline.
After a successful product push to `main` with a package version increase, it
verifies both archives against their checksums and source revision, tags the
commit, and publishes a GitHub prerelease. Pull requests and manual runs can
run the checks and builds. To retry publication, re-run the workflow from the
original push. Earlier tags can have Actions artifacts only.

Build tags use the package version and full commit ID, for example
`v0.2.0-dev.g<full-commit-sha>`. Local builds report a `-dev.local` version.

## Development

Install stable Rust with rustfmt, Clippy and `llvm-tools-preview` as specified
in [rust-toolchain.toml](rust-toolchain.toml). Install just, Python 3.11+,
Git and build tools. Linux also needs npm and Node.js 20.19+ in the 20.x
series or 22.12+. For the Python environment test, use Linux Python with
venv and bundled pip 22.3 or later. Set `RUSTWARD_TEST_PYTHON` to an absolute
interpreter path to override `/usr/bin/python3`.

```sh
cargo install cargo-llvm-cov --version 0.9.1 --locked
just hooks-install
just doctor
just check
```

`just doctor` checks the main development tools and hook configuration.
It does not install packages or test browser and host runners.

Increase the package version once per batch sent to `main`. Use
`just bump minor` for a new action or capability such as output search.
Use `just bump patch` for fixes, presentation changes and maintenance.
Commit both Cargo files. Changes limited to Markdown at the root or under
`docs/` need no bump and do not publish a prerelease.

The pre-push hook checks the range from the previous remote commit.
CI checks the same range on push and the proposed merge on pull requests.
A missing bump blocks packaging and publication.

The prepared-runtime tests check directory ownership and permissions. If the
checkout path fails those checks, set `RUSTWARD_TEST_FIXTURE_ROOT` to an
existing absolute directory owned by your user. The directory and its parents
must allow traversal by all users and deny group and other write access.
The parents must belong to your user or root. The path must be free of symlinks.

Rustward runs tasks on Linux with systemd on x86-64 and ARM64. On macOS,
build and test the shared code with Rust and Apple’s Command Line Tools:

```sh
cargo build --locked --all-targets --all-features
cargo test --locked --all-targets --all-features
```

The macOS build includes `rustward validate`. Linux service, task execution,
and host acceptance tests require Linux.

On Linux, Cargo installs locked frontend dependencies and embeds the Vite
build. The service needs no Node.js at runtime. Native macOS builds omit the console.

Start the synthetic web console:

```sh
just web-preview
```

On Linux this builds and runs the preview directly. On macOS start Docker
Desktop first. The command builds the Linux preview in a container and
publishes it at `http://127.0.0.1:4173`. To use another port, run
`just web-preview-container 4174`. Press Ctrl+C to stop the preview.

For Vite development, start the synthetic preview on port 4173. On Linux run
`cargo run --locked --features web-preview -- web-preview 4173`. On macOS run
`just web-preview-container 4173`. In a second terminal run:

```sh
npm --prefix web ci --include=dev
npm --prefix web run dev
```

Open `http://127.0.0.1:5173`. Vite updates the UI as you edit it and forwards
API calls to the synthetic preview on loopback.

Run the browser tests on Linux:

```sh
just web-test
```

Playwright tests the production assets embedded in the Rust binary. It uses
rootless Podman when available. Run `RUSTWARD_WEB_CONTAINER=none just web-test`
to use local Chromium libraries. Browser failure screenshots and traces go
under `~/artifacts/rustward/web/`. `just check` also runs the frontend source
and TypeScript checks. To run those checks alone, use `just web-check`.

On Linux, run `just recovery-test` for retention and restore or
`just telemetry-test` for monitoring. `just pilot-test` uses Podman or Docker
and a loopback SMTP sink. The full Docker suite also tests systemd restore.

Run the integration suite from a Linux checkout:

```sh
just acceptance-container
```

This builds the current source and runs A01–A10, including systemd and
SSH, in unprivileged nspawn. See [runner setup](#prepare-an-integration-runner).
For a remote runner, point `RUSTWARD_NSPAWN_RUNNER` at an executable that
forwards input and output to `acceptance/nspawn-runner.sh`.

To use a prepared disposable QEMU runner on x86-64 Linux, install
`qemu-system-x86` and give the current user access to `/dev/kvm`. Set the path
to the persistent runner directory and run the same command:

```sh
export RUSTWARD_QEMU_STATE_DIR=/absolute/path/to/runner
just acceptance-container
```

The same setting works with the pre-push hook. The launcher uses KVM and
shuts down the VM after the test. The directory must contain the writable
Debian runner disk `runner.qcow2`, its cloud-init seed `seed.iso`, the
synthetic SSH identity `access-key`, and the pinned guest key in
`known-hosts` under the alias `rustward-qemu`. It forwards only local
port 22286 to SSH. The guest uses the `nspawn-runner` account and the
read-only base image `/var/lib/rustward-runner/debian-13-base.raw`.
The launcher sends the current nspawn runner script to the guest.

Run `just acceptance-docker` for the local cases on Docker. Run
`just acceptance-ssh` for all cases on Docker.

No fleet access or private credentials are needed.

`just coverage` runs all test targets and enforces 95% Rust line coverage
with `cargo-llvm-cov --fail-under-lines 95`. Integration-test and example
sources are excluded. Coverage may decrease within that limit.

The hooks divide the checks as follows:

| Hook | Checks | Manual command |
| --- | --- | --- |
| Pre-commit | Staged file size and whitespace errors, rustfmt, and Clippy with warnings treated as errors | `just check-file-size`, `git diff --cached --check`, and `just check-commit` |
| Pre-push | Package version, project and repository checks, 95% line coverage and A01–A10 | `python3 -I -B scripts/version.py check <base-sha> <head-sha>`, then `just check && just acceptance-nspawn` |

Rust checks use the working tree. For a partial commit, run them with only the
intended changes present. Before a push, run them on the commit to be pushed.
Each checkout needs `just hooks-install` to set the local Git `core.hooksPath`
to `.githooks`.

### Prepare an integration runner

Use a dedicated Linux runner with Debian 13 and systemd 257. Install
`systemd-container` and make the `systemd-mountfsd.socket` and
`systemd-nsresourced.socket` units available. The host kernel must have active
BPF LSM and cgroup v2. Enable linger for a dedicated runner account. Run the
acceptance command as that account.

Prepare a Debian 13 root filesystem with systemd as PID 1. Install `dbus`,
`dbus-user-session`, `libpam-systemd`, `git`, `ansible-core`, `openssh-client`, `openssh-server`,
`python3`, `python3-venv`, `python3-prometheus-client`, `python3-aiosmtpd`, `nginx`, `openssl`,
`prometheus`, `prometheus-alertmanager`, `mount`, and `util-linux`. Create the
non-root `rustward` account and enable linger. For that account's `user@UID.service`, set
`NoNewPrivileges=yes` and clear `CapabilityBoundingSet` and
`AmbientCapabilities`. Mask the default SSH, Nginx, Prometheus, and
Alertmanager services and the SSH socket. The suite starts its own instances
in the private network namespace. Its SSH targets use separate PID and mount
namespaces and listen only on loopback addresses.
The user manager needs the cgroup v2 memory, PID, and CPU controllers.
The systemd tests read the limits from the run's cgroup.

Put the filesystem in a GPT image with a Linux root partition for the runner's
architecture. Keep this base image read-only to the runner account. Create a
separate ordinary file at `/var/lib/machines/rwtest.raw` and an adjacent lock
file named `.#rwtest.raw.lck`. Give the runner account write access to those
two files and traversal access to the directory. The runner overwrites this
image slot from the base before each test. Keep the machine directory owned by
the administrator. On this dedicated runner, set
`SYSTEMD_MOUNTFSD_TRUSTED_DIRECTORIES=1` in a service drop-in for
`systemd-mountfsd.service` to allow the staged image. The same constraints
apply to an alternate slot selected with `RUSTWARD_NSPAWN_IMAGE_SLOT`.

The Rust build requires the development tools above and `strip` from binutils.
Keep the build distribution compatible with Debian 13. The hook fails if the
runner is unavailable or the test does not produce complete pass evidence.
Logs and evidence go under `~/artifacts/rustward/nspawn/`.

### Dependency updates

Dependabot groups weekly updates by ecosystem for Cargo, npm, GitHub Actions
and Docker. Debian major image updates are excluded. The same version gate
applies. A maintainer with write access updates the pull request branch
against current `main`, runs `just bump patch` if needed, commits both Cargo
files and pushes to that branch. Wait for the checks on the updated merge.

### File size and links

Keep authored files at or below 20,000 bytes (5,000 tokens at four bytes per
token). Split larger files by responsibility. For generated files only,
stage an exact path with `-token-limit` in `.gitattributes`. Both lockfiles
use this exemption. The pre-commit check reads staged changes and attributes.
It skips deletions and submodules. Unstaged content cannot change its result.

`just check` includes `just check-repository`. It checks working tree sizes
and local inline Markdown links, including heading links, in tracked and
unignored new files. CI runs this check in the checkout before running
`just check-project` in the build image.

Keep deployment configuration outside this repository. Do not copy fleet credentials
or production inventory into this repository.

Rustward is licensed under the [Apache License, Version 2.0](LICENSE).
