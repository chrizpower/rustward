check: check-repository check-project

check-repository:
    python3 -I -B scripts/check_repository.py

doctor:
    python3 -I -B scripts/doctor.py

check-project: check-commit web-check
    just check-acceptance-fixtures
    bash tests/file-size.sh
    bash tests/file-size-isolation.sh
    python3 -I -B tests/version_test.py
    python3 -I -B tests/hygiene_test.py
    cargo test --locked --all-targets
    just coverage

check-commit:
    cargo fmt --all -- --check
    cargo clippy --locked --all-targets -- -D warnings

coverage:
    cargo llvm-cov --locked --workspace --all-targets --ignore-filename-regex '(^|/)(tests|examples)/' --fail-under-lines 95

check-file-size:
    bash scripts/check-staged-file-size

hooks-install:
    git config --local core.hooksPath .githooks

bump kind:
    python3 -I -B scripts/version.py bump {{quote(kind)}}

# These commands use synthetic data on a prepared nspawn or Docker runner.
acceptance-container: acceptance-nspawn

acceptance-nspawn:
    python3 -I -B -c 'import sys; sys.path.insert(0, "acceptance"); import nspawn; sys.exit(nspawn.main())'

acceptance-docker:
    python3 -I -B acceptance/container.py

acceptance-ssh:
    python3 -I -B acceptance/container.py --remote

acceptance-host root tools user="rustward":
    python3 -I -B -c 'import sys; sys.path.insert(0, "acceptance"); from inside import main; sys.exit(main())' --root {{quote(root)}} --tools {{quote(tools)}} --user {{quote(user)}} --source-revision "$(git rev-parse HEAD)"

check-acceptance-fixtures:
    python3 -B -m unittest discover -s acceptance/tests -p 'test_*.py'

web-preview:
    case "$(uname -s)" in Linux) cargo run --locked --features web-preview -- web-preview ;; *) python3 -I -B tests/web/preview_container.py ;; esac

web-preview-container port="4173":
    python3 -I -B tests/web/preview_container.py {{quote(port)}}

web-check:
    python3 -I -B tests/web/check_source.py
    npm --prefix web ci --include=dev
    npm --prefix web run check

web-test:
    python3 -B tests/web/run.py

recovery-test:
    cargo test --locked --lib service::maintenance::tests

telemetry-test:
    cargo test --locked --lib telemetry::tests
    cargo test --locked --lib service::web::tests
    cargo test --locked --lib service::tests

pilot-test:
    python3 -B acceptance/pilot_container.py
