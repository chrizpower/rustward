# Rustward

Rustward is a small Rust task executor for one trusted administrator. The local
service runs generic commands through a dedicated systemd user manager.
It supports manual admission, UTC scheduling, live configuration reload,
cancellation, recovery, review, and bounded output capture. Ansible is the
first workload. A private web console supports task definition inspection,
task submission, run output, schedule controls, and review. Rustward expires
eligible history by age and supports offline application-state backup and
restore, structured service logs, and private monitoring routes.

Validate the synthetic configuration:

```sh
cargo run --locked -- validate examples/rustward.toml
```

The loader reads version 2 TOML service settings and one file per task and
schedule. Relative paths under the definition roots supply IDs. The service
loads the complete set at startup and supports explicit reload. See the [synthetic settings](examples/rustward.toml).

## Configure tasks and schedules

Keep service settings in `rustward.toml`. Relative storage and definition
paths resolve from that file. Both definition roots must exist. Use lowercase
TOML paths such as `tasks/backup/database.toml` for the task ID
`backup/database`. Keep symlinks, editor backups, and unrelated files out of
the roots. Publish a complete configuration directory, then reload through
`rustward ctl` with `{"command":"reload"}`.
`rustward validate` checks definitions and their references without opening
the state database or running commands.

In the console, select a task name to inspect its execution settings, timing,
arguments, and input schema. Select an input reference in **Arguments** to see
its definition. Select **Run task** on the task page or in the **Tasks** overview
to open the submission form. In the overview, select **Cancel run** beside the
queued or active run you want to stop.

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

Dispatch fetches the branch over SSH. The run detail shows its pinned commit.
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
For the isolated Python test, Linux development checks also need Python venv
support with bundled pip 22.3 or later. Set `RUSTWARD_TEST_PYTHON` to use a
different absolute Python path for this test.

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

Install stable Rust, rustfmt, Clippy, just, Python 3.11+, and build tools.
Coverage checks also need `llvm-tools-preview` (selected in
`rust-toolchain.toml`), and
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov).

Install the coverage tool and enable the repository Git hooks:

```sh
cargo install cargo-llvm-cov --version 0.9.1 --locked
just hooks-install
```

Increase the package version once per batch of product changes sent to `main`.
Use `just bump patch` for fixes and small interface changes. Use
`just bump minor` for new capabilities. Commit both `Cargo.toml` and
`Cargo.lock` with the change. Edits limited to Markdown at the repository root
or in `docs/` can keep the current version.

The pre-push hook compares the commits being sent to `main` with the previous
remote commit. GitHub Actions checks the same range on direct pushes and
checks the proposed merge on pull requests. A missing bump blocks packaging
and publication. Markdown-only pushes do not publish a prerelease.

```sh
just check
```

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

Linux builds also require Node.js 20.19+ in the 20.x series, or 22.12+, and npm.
Cargo installs the locked frontend dependencies and embeds the Vite production
build. The Linux service runs with Rust alone. Native macOS Cargo builds do
not build the console.

For deployment behind Nginx, append
`--web-tcp <ip:port> <public-origin> <proxy-token-file>` to `rustward serve`
for a plain HTTP backend. For example, bind to `0.0.0.0:8080` inside a
container and use the browser-facing origin `https://rustward.example`.
Keep the backend port on a private network shared only with Nginx. Nginx
authenticates clients, preserves the original Host header, and replaces
`X-Rustward-Proxy-Token` on each proxied route with the value from the
service's private token file. Generate that value with `openssl rand -hex 32`
and make the file readable only by the service UID. The existing
`--web <socket> <https-origin> <proxy-uid>` option serves the console over a
Unix socket.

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

Run the synthetic retention and restore tests on Linux:

```sh
just recovery-test
```

Run `just telemetry-test` on Linux for monitoring checks. To rehearse alert
delivery in an isolated container, run:

```sh
just pilot-test
```

The rehearsal uses Podman or Docker and sends test mail to a loopback SMTP
sink. The full Docker suite also rehearses a backup and restore with systemd.

Run the integration suite from a Linux checkout:

```sh
just acceptance-container
```

This command builds the current source and runs A01–A10, including the local
systemd and SSH cases, in an unprivileged `systemd-nspawn` container. The
Debian 13 runner needs cgroup v2, active BPF LSM, and the systemd mount and
namespace helpers.
Set `RUSTWARD_NSPAWN_BASE_IMAGE` to the runner's prepared GPT image. A Linux
checkout without a local runner can set `RUSTWARD_NSPAWN_RUNNER` to an
executable that forwards input and output to `acceptance/nspawn-runner.sh`.
See the [runner setup](#prepare-an-integration-runner).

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

`just coverage` runs all test targets and checks Rust line coverage. It excludes
integration-test and example source files from the measurement. Coverage must
be at least 95%. Coverage can decrease while it remains at or above 95%.
`cargo-llvm-cov --fail-under-lines 95` enforces this fixed minimum directly.

The hooks divide the checks as follows:

| Hook | Checks | Manual command |
| --- | --- | --- |
| Pre-commit | Staged file size and whitespace errors, rustfmt, and Clippy with warnings treated as errors | `just check-file-size`, `git diff --cached --check`, and `just check-commit` |
| Pre-push | Package version, Rust checks, the 95% line coverage minimum, and A01–A10 acceptance | `python3 -I -B scripts/version.py check <base-sha> <head-sha>`, then `just check && just acceptance-nspawn` |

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
`dbus-user-session`, `libpam-systemd`, `ansible-core`, `openssh-client`, `openssh-server`,
`python3`, `python3-venv`, `python3-prometheus-client`, `python3-aiosmtpd`, `nginx`, `openssl`,
`prometheus`, `prometheus-alertmanager`, `mount`, and `util-linux`. Create the
non-root `rustward`
account and enable linger. For that account's `user@UID.service`, set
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

Dependabot groups weekly version updates into one pull request each for Cargo,
npm, GitHub Actions, and Docker when updates are available. Each group includes
major, minor, and patch updates. Debian major image updates are excluded.
Update pull requests use the same CI checks as other pull requests.

The file size check reads only added, copied, modified, renamed, or type-changed
files in the Git index. Each file must be at most 5,000 tokens, where tokens equal
bytes divided by four (20,000 bytes). Unstaged content does not affect this check.
Deleted files and submodules are skipped.

`Cargo.lock` is excluded through `-token-limit` in `.gitattributes`. For other
machine-generated files, add an exact path with `-token-limit` and stage the rule.
The check uses staged attributes. Authored source, tests, and documentation must
stay within the limit. A failure lists the files and gives instructions to split
them. `just check` tests these rules with a synthetic Git repository. The tests
clear inherited Git repository settings before creating fixtures. A regression
test checks that inherited Git paths do not change the parent repository.

Keep deployment configuration outside this repository. Do not copy fleet credentials
or production inventory into this repository.

Rustward is licensed under the [Apache License, Version 2.0](LICENSE).
