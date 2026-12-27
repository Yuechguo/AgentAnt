# Isolated lab: no target accepts a production URL, calls a real model or mutates a shared database.
# Only the explicit test-compose target starts containers, under a fresh project name.
.DEFAULT_GOAL := check
# A single cargo invocation parallelizes internally. Never race two of them
# against the same target directory on shared filesystems.
.NOTPARALLEL:
PYTHON ?= python3
CONSOLE := pnpm --dir apps/console
LAB := AGENTANT_TEST_TEMPLATE=1 $(PYTHON) -m unittest discover -s tests/lab -v
# Test the packaged applications on a short workload without opting into a
# two-hour test. A full run always uses release binaries.
DRILL_RELEASE := $(if $(filter 1,$(FULL) $(LAB_RELEASE)),release)
PROFILE := $(if $(filter 1,$(FULL)),--full,--small$(if $(DRILL_RELEASE), --release))
MODEL_SAMPLES ?= 100
export PYTHONDONTWRITEBYTECODE := 1
# Physical recovery, process drills and the interactive lab must always
# provision their own PGDATA. Only the unittest launcher opts into cloning.
unexport AGENTANT_TEST_TEMPLATE

# Optional, untracked toolchains on development machines. A normal checkout
# uses rustup, node, pnpm and PostgreSQL 16 from the environment.
ifneq ($(wildcard local/cargo/bin/cargo),)
export CARGO_HOME := $(CURDIR)/local/cargo
export RUSTUP_HOME := $(CURDIR)/local/rustup
export PATH := $(CARGO_HOME)/bin:$(PATH)
endif
ifneq ($(wildcard local/node/bin/node),)
export PATH := $(CURDIR)/local/node/bin:$(PATH)
PNPM_STORE := --store-dir="$(CURDIR)/local/node/store"
endif
ifneq ($(wildcard local/pg/usr/lib/postgresql/16/bin/initdb),)
export PATH := $(CURDIR)/local/pg/usr/lib/postgresql/16/bin:$(PATH)
export LD_LIBRARY_PATH := $(CURDIR)/local/pg/usr/lib/x86_64-linux-gnu$(if $(LD_LIBRARY_PATH),:$(LD_LIBRARY_PATH))
else ifneq ($(wildcard /usr/lib/postgresql/16/bin/initdb),)
export PATH := /usr/lib/postgresql/16/bin:$(PATH)
endif

.PHONY: check lint test-rust release build console-deps console-test console-build \
        contracts verify-contracts test-adapters test-fixtures test-integration \
        test-1a test-d03 test-mail-reconcile test-model-off test-db-failover sandbox \
        test-handoff test-delivery test-knowledge test-event-recovery test-compat \
        test-compat-binaries test-notification-latency test-mixed-load test-restore \
        test-application-failover test-agent-clients test-rollout test-model-compare \
        test-extensions test-drivers local-drill sandbox-knowledge sandbox-support sandbox-model \
        check-docs package-lab test-package-lab test-install test-workflows test-fde-weekly \
        check-compose test-compose

check: lint contracts check-docs test-rust console-test test-fixtures test-drivers test-rollout test-integration release

lint:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

test-rust:
	cargo test --workspace --locked

release:
	cargo build --workspace --release --locked --bins --example lab_migrate

build:
	cargo build --workspace --bins --examples --locked

package-lab: release console-build
	$(PYTHON) -m ops.package_lab

test-package-lab: release console-build
	$(PYTHON) tests/lab/package_smoke.py

check-compose:
	$(PYTHON) tests/lab/compose_smoke.py

test-compose:
	$(PYTHON) tests/lab/compose_smoke.py --run

console-deps:
	$(CONSOLE) install --frozen-lockfile $(PNPM_STORE)

console-test: console-deps
	$(CONSOLE) run typecheck
	$(CONSOLE) run test

# Never expose a debug build, even when the local sandbox runs debug services.
console-build: console-deps release
	$(CONSOLE) run build
	$(PYTHON) -m ops.package_client

contracts:
	$(PYTHON) tests/contracts/check.py

check-docs:
	$(PYTHON) tests/contracts/doc_links.py

verify-contracts: contracts console-test
	cargo test --locked -p ant-client -p ant-cli

test-adapters:
	cargo test --locked -p ant-ports -p ant-knowledge -p ant-memory

test-fixtures:
	$(PYTHON) -m unittest discover -s tests/isolation -v

test-drivers:
	$(PYTHON) -m unittest discover -s tests/load -v

test-rollout:
	$(PYTHON) -m unittest discover -s tests/rollout -v

test-integration: build console-build
	$(LAB)

test-install: build console-build
	$(CONSOLE) run typecheck
	$(CONSOLE) exec vitest run tests/install.test.ts tests/console.test.tsx
	$(PYTHON) -m unittest tests.rollout.test_package_lab -v
	$(LAB) -k test_install. -k test_console_assets -k test_interactive_sandbox_cleanup

# Focused phase 1A replay; the full check also exercises the console and G0.
test-1a: contracts build
	cargo test --locked -p ant-application -p ant-postgres -p ant-proxy -p ant-worker -p ant-client -p ant-cli
	$(LAB) -k test_identity -k test_notifications -k test_jobs

test-d03: contracts build console-test console-build
	cargo test --locked -p ant-mail -p ant-client -p ant-cli
	$(LAB) -k 'test_mail.*' -k 'test_clients.*' -k 'test_service.*'

test-handoff: contracts build console-build
	$(LAB) -k test_handoff -k test_cli_workflow -k test_tasks

test-workflows: contracts build console-deps
	cargo test --locked -p ant-application -p ant-client -p ant-cli -p ant-postgres -p ant-proxy
	$(LAB) -k test_registry. -k test_workflows. -k test_native_fde. -k test_runtime_cli. -k test_federation.

test-fde-weekly: contracts build console-deps
	$(LAB) -k test_native_fde.

test-delivery: test-mail-reconcile
	$(LAB) -k test_mail -k test_receipts

test-knowledge: contracts build test-adapters
	$(LAB) -k test_collector -k test_knowledge -k test_contexts -k test_library

test-event-recovery: build
	$(LAB) -k test_notifications -k test_receipts -k test_limits

test-compat: verify-contracts build
	$(LAB) -k test_compat -k test_service

# Optional, requires actual D03 executables; no fixture fallback.
test-compat-binaries: build
	$(PYTHON) -m tests.lab.mixed_versions

test-extensions: contracts build console-test console-build
	$(LAB) -k test_experts -k test_library -k test_models -k test_contexts -k test_receipts -k test_cli_workflow -k test_demos

# Full T03 volume on synthetic loopback identities, separate from normal CI.
test-mail-reconcile: build $(DRILL_RELEASE)
	$(PYTHON) tests/lab/mail_reconcile.py $(if $(DRILL_RELEASE),--release)

test-model-off: contracts build
	$(LAB) -k model_off

test-model-compare: build
	$(PYTHON) tests/lab/model_compare.py --samples "$(MODEL_SAMPLES)"

# Explicit opt-in; all processes, sources and listeners must be local.
local-drill:
ifneq ($(LOCAL_DISPOSABLE),1)
	$(error Read ops/reliability.md and ops/postgres-failover.md before setting LOCAL_DISPOSABLE=1)
endif

test-application-failover test-restore test-notification-latency test-mixed-load: local-drill build $(DRILL_RELEASE)

test-db-failover: local-drill
	$(PYTHON) tests/ha/failover.py --local-disposable
	$(MAKE) test-application-failover

test-application-failover:
	$(PYTHON) tests/ha/application.py failover --local-disposable $(PROFILE)

test-restore:
	$(PYTHON) tests/ha/application.py restore --local-disposable $(PROFILE)

test-notification-latency:
	$(PYTHON) tests/load/workload.py t04 --local-disposable $(PROFILE)

test-mixed-load:
	$(PYTHON) tests/load/workload.py t24 --local-disposable $(PROFILE)

# D36 is an external trial, not a second name for test-handoff. Offline
# evidence inspection can identify missing inputs but can never authorize.
test-agent-clients:
	$(PYTHON) -m ops.rollout requirements D36
	@test -n "$$EVIDENCE_DIR" && test -n "$$EVIDENCE_HEAD" || { \
	    echo "Missing runtime evidence and independently pinned head; see ops/rollout/README.md" >&2; exit 1; }
	$(PYTHON) -m ops.rollout review clients "$$EVIDENCE_DIR" --head "$$EVIDENCE_HEAD"

sandbox: build console-build
	$(PYTHON) tests/lab/sandbox.py

sandbox-knowledge: build console-build
	AGENTANT_LAB_INGEST=1 $(PYTHON) tests/lab/sandbox.py

sandbox-support: build console-build
	$(PYTHON) tests/lab/sandbox.py --support

sandbox-model: build console-build
	$(PYTHON) tests/lab/sandbox.py --mock-model
