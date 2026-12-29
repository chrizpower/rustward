# Rustward

Rustward runs tasks on Linux for one trusted administrator. Define tasks in
TOML. Request runs from the private web console or local CLI, or set a
schedule. Select systemd or native Linux supervision.

Rustward stores run history and output locally. Uncertain external work
blocks dispatch until you review the evidence and
[acknowledge the review](docs/ARCHITECTURE.md#administrator-review-and-acknowledgement).

[Try the console](#try-the-console) · [Download](#download-linux-executables) ·
[Configure tasks](#configure-tasks-and-schedules) · [Start the service](#start-and-control-the-service) ·
[Development](#development) · [Documentation](#documentation)

![Tasks in light mode with active and paused schedules and database backup run #42 in progress](docs/screenshots/tasks.png)

## Try the console

The preview simulates runs. Install the [development tools](#development)
and run this command from the checkout.

```sh
just web-preview
```

On Linux, open the URL printed in the terminal. On macOS, start Docker
Desktop before running the command, then open `http://127.0.0.1:4173`. Use
`just web-preview-container 4174` for a different container port.

1. In **Tasks**, select **Run task** beside **Simple task**. For a task with
   inputs, select **Configure and run**.
2. In **Runs**, select **Failed** or enter a run number or ID and press Enter.
   Select a run for timing and live output. Scroll up to pause automatic
   scrolling. Select **Jump to latest** to resume.
3. Search standard output with **Find in output**. **Copy** and **Download**
   include the entire retained stream, even during a search.
4. Press Ctrl+C in the terminal to stop the preview.

![Run #42 in dark mode with a successful backup, queue time, duration and two highlighted checksum matches](docs/screenshots/run-details.png)

## Download Linux executables

Get the archive and its `.sha256` file from
[GitHub Releases](https://github.com/chrizpower/rustward/releases).
In the download directory, set `arch` to `x86_64` or `aarch64`. Verify the
checksum before you extract the archive.

```sh
arch=aarch64
sha256sum --check "rustward-linux-$arch.tar.gz.sha256"
tar -xzf "rustward-linux-$arch.tar.gz"
```

The archive contains `rustward`, `rustward-exec`, `LICENSE`, and `BUILD-INFO.json`.
Both executables report the packaged version with `--version`. The console
is embedded in `rustward`. You only need Node.js to build the console.

## Configure tasks and schedules

Start with the version 2 [service settings](examples/rustward.toml),
[task](examples/tasks/synthetic-report.toml) and
[schedule](examples/schedules/report-daily.toml). From the checkout root,
validate the example without opening the state database or starting a task.

```sh
cargo run --locked -- validate examples/rustward.toml
```

Keep service settings in `rustward.toml`. Give each task and schedule its own
TOML file. Relative storage and definition paths resolve from the service
file. Both definition roots must exist. The path `tasks/backup/database.toml`
gives the task ID `backup/database`. Use lowercase names. Keep symlinks,
editor backups and unrelated files out of the roots.

Publish the complete set and send `{"command":"reload"}` through `rustward ctl`.
If validation fails, the previous definitions stay active. To enable
[email alerts](docs/ARCHITECTURE.md#email-alerts), set `[email]` in the
service file and restart the service.

### Tasks and inputs

Select a task label to see settings, timing, arguments and inputs.
Select an input reference in **Arguments** to see its definition.
Use **Cancel run** to request cancellation of a queued or active run.

Each literal or input reference supplies one argument. Rustward preserves
order without shell expansion, splitting or interpolation. Use an option
separator if needed. Inputs take strings, signed 64-bit integers or booleans.
A referenced input must be required or have a default.
Omit a value to use its default. Rustward validates even unused inputs.

### Schedules

A schedule specifies a task ID, a UTC cron expression and optional fixed
inputs. The five fields are minute, hour, day of month, month and day of week.
Sunday is 0. Use `*`, numbers, comma-separated lists or ascending ranges.
At least one day field must be `*`. For example, `0 2 * * 1-5` is due at 02:00
UTC on weekdays.

Expand a task’s schedule summary to pause or resume individual schedules.
The console shows local times. Hover over a timestamp for UTC.

- **Scheduling** → **Pause** skips due occurrences. Manual requests remain
  eligible. Resume does not replay skipped occurrences.
- **Dispatch** → **Pause** keeps queued runs waiting. Active runs continue.

### Migrate a version 1 configuration

Set `version = 2`, then move each task and schedule to its own file.
Preserve IDs in the relative filenames. Remove inline task IDs and keep
input IDs. See the [loader tests](tests/layout.rs).

### Supply a credential

If a task needs a credential, set both fields after all top-level settings.

```toml
[credential]
name = "vault-password"
delivery = "stdin"
```

Use `"stdin"` for one stream of 1–4096 bytes on standard input. Request a
new run after failure or uncertain delivery. The program can retain the value.
Use `"file"` for a private 0400 file. Read its path from `RUSTWARD_CREDENTIAL_FILE`.

Use up to 64 lowercase ASCII letters, digits or hyphens. Start with a
letter. Provision the encrypted file at
`/etc/rustward/credentials/<task-id>/<name>.cred`. Use a root-owned
regular file with mode 0640, the service’s primary group, one link and no
ACL. Use root-owned directories with service search access. Prohibit
symlinks and group or other writes.
For example, on a host with TPM2, use `systemd-creds encrypt --with-key=host+tpm2`,
`--uid=<service-account>`, and `--name=<name>`. Keep the plaintext and the
recovery source outside Rustward state and backups. Replace the encrypted
file atomically to rotate it. Remove the file to revoke future delivery.

Both modes require a pinned runtime `bin/systemd-creds`, its dependencies,
and noninteractive user-scoped decryption through `systemd-creds.socket`.
Rustward retains the name and delivery mode at admission.

### Run from a private Git repository

Use a repository table in place of the task's `working_directory`. The
program comes from the prepared runtime or a shared Python environment. The
optional directory is relative to the checkout. For example, a playbook argument of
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
Rustward removes unused checkouts under storage pressure. Run details show
the failure stage and reason when available, even if the command never starts.
Put output in `RUSTWARD_WORK_DIRECTORY`. Tracked symlinks, submodules and Git
LFS pointers cause preparation to fail. Provision the separate preparation
account and socket before dispatching [repository tasks](docs/ARCHITECTURE.md#repository-preparation).

### Share a Python environment

Use `python_environment` with an executable filename in its `bin` directory.
This task runs a playbook with Ansible from the `operations` environment.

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
separately with the [administrator commands](docs/ARCHITECTURE.md#shared-python-environments).

## Start and control the service

Set `supervisor = "systemd"` (default) or `"native"` under `[execution]`.
Prepare the [Linux accounts and isolation](docs/ARCHITECTURE.md#prepared-runtimes).
Give the service account private state, output and work directories.
To switch or switch back, change the setting and restart. Keep the same
database and catalogs. If recovery requires the previous supervisor, restart
under it and complete recovery before switching.

Use absolute paths for the [catalogs](docs/ARCHITECTURE.md#prepared-runtimes)
and work root. Set `runtime_id` to the prepared runtime ID and
`preparation_uid` to the separate preparation account’s numeric UID.

```sh
rustward serve rustward.toml main /path/to/runtimes /path/to/hosts \
  /path/to/work "$runtime_id" "$preparation_uid"
```

First startup, same-supervisor restart and pending review pause dispatch.
A switch otherwise keeps the dispatch setting. Check status before resuming.

```sh
printf '%s\n' '{"command":"service_status"}' | rustward ctl main
printf '%s\n' '{"command":"resume"}' | rustward ctl main
```

Use the same service name, UID and network namespace for `serve` and `ctl`.
Review blocks still apply after you resume dispatch. SIGTERM, SIGINT and
`shutdown` close admission and dispatch while active runs finish.

The service supports offline backup and restore, output retention,
service logs and private monitoring. See the
[architecture overview](docs/ARCHITECTURE.md) for the storage and recovery model.

### Private web access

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

## Development

Install stable Rust with rustfmt, Clippy and `llvm-tools-preview` as specified
in [rust-toolchain.toml](rust-toolchain.toml). Install just, Python 3.11+,
Git and build tools. Linux also needs npm and Node.js 20.19+ in the 20.x
series or 22.12+. For the Python environment test, use Linux Python with
venv and bundled pip 22.3 or later. Set `RUSTWARD_TEST_PYTHON` to an absolute
interpreter path to override `/usr/bin/python3`.

```sh
cargo install cargo-llvm-cov --version 0.9.4 --locked
just hooks-install
just doctor
just check
```

`just doctor` checks the main development tools and hook configuration.
It does not install packages or test browser and host runners.
`just check` includes [terminology checks](AGENTS.md#terminology-principles).

### Linux releases

The [Linux build workflow](.github/workflows/linux-builds.yml) tests and builds
on AMD64 and ARM64 for each branch push, pull request and manual run.
Use isolated, disposable runners with the `self-hosted`, `linux`, and
`x64` or `arm64` labels.
Install Git, Python 3.11+, Docker with BuildKit and the GitHub CLI.
Use a CLI that reports asset digests in `gh release view --json assets`.
Docker runs the project and browser checks.

A version increase on `main` publishes a prerelease after the workflow
verifies both Debian 13 archives. Retry publication from the original push.
Tags use `v0.2.0-dev.g<full-commit-sha>`. Local builds use `-dev.local`.

For each batch to `main`, run `just bump minor` for new capabilities or
`just bump patch` for fixes and maintenance. Commit both Cargo files.
Changes limited to Markdown at the root or under `docs/` need no bump
and publish no prerelease. CI checks versions across pushes to `main`
and proposed merges into `main`.

### Platform checks

The prepared-runtime tests check directory ownership and permissions. If the
checkout path fails those checks, set `RUSTWARD_TEST_FIXTURE_ROOT` to an
existing absolute directory owned by your user. The directory and its parents
must allow traversal by all users and deny group and other write access.
The parents must belong to your user or root. The path must be free of symlinks.

Linux targets include x86-64 and ARM64. On macOS,
build and test the shared code with Rust and Apple’s Command Line Tools.

```sh
cargo build --locked --all-targets --all-features
cargo test --locked --all-targets --all-features
```

The macOS build includes `rustward validate`. Linux service, task execution,
and host acceptance tests require Linux.

### Console development

On Linux, Cargo installs locked frontend dependencies and embeds the Vite
build. Native macOS builds omit the console. See [Try the console](#try-the-console)
for the preview.

For Vite development, start the synthetic preview on port 4173. On Linux run
`cargo run --locked --features web-preview -- web-preview 4173`. On macOS run
`just web-preview-container 4173`. Start Vite in a second terminal.

```sh
npm --prefix web ci --include=dev
npm --prefix web run dev
```

Open `http://127.0.0.1:5173`. Vite updates the UI as you edit it and forwards
API calls to the synthetic preview on loopback.

Run the browser tests on Linux with Playwright.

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

### Integration tests

Run the integration suite from a Linux checkout.

```sh
just acceptance-container
```

This builds the current source and runs A01–A10, including systemd and
SSH, in unprivileged nspawn. See [runner setup](#prepare-an-integration-runner).
For a remote runner, point `RUSTWARD_NSPAWN_RUNNER` at an executable that
forwards input and output to `acceptance/nspawn-runner.sh`.

To use a prepared disposable QEMU runner on x86-64 Linux, install
`qemu-system-x86` and give the current user access to `/dev/kvm`. Set the path
to the persistent runner directory and run the same command.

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

### Git hooks

| Hook | Checks | Manual command |
| --- | --- | --- |
| Pre-commit | Staged file size and whitespace errors, rustfmt, and Clippy with warnings treated as errors | `just check-file-size`, `git diff --cached --check`, and `just check-commit` |
| Pre-push | Package version, project and repository checks, 95% line coverage and A01–A10 | `python3 -I -B scripts/version.py check <base-sha> <head-sha>`, then `just check && just acceptance-nspawn` |

Rust checks use the working tree. Check only the intended changes before a
partial commit. Run `just hooks-install` in each checkout.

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

Keep authored files at or below 20,000 bytes. Split larger files by
responsibility. Only generated files can use an exact `-token-limit`
entry in `.gitattributes`, as the lockfiles and screenshots do.

Pre-commit checks staged sizes and attributes. `just check-repository`
checks working tree sizes and local Markdown links, including headings,
in tracked and unignored new files. Both `just check` and CI run it.

Keep deployment configuration outside this repository. Do not copy fleet credentials
or production inventory into this repository.

## License

Rustward is licensed under the [Apache License, Version 2.0](LICENSE).
