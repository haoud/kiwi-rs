all: build

# Build the userspace and kernel
build: build-user build-kernel

# Build the kernel
build-kernel:
	cd kernel && cargo build --release

# Build the userspace
build-user:
	cd user && make build

# Run the kernel
run: build-user
	cd kernel && cargo run --release

# Build the kernel with the debug console
build-debug: build-user
	cd kernel && cargo build --release --features debug-console

# Run the kernel with the debug console
run-debug: build-user
	cd kernel && cargo run --release --features debug-console

# The toolchain of the kernel, also used to test the console crate on the host
TOOLCHAIN := $(shell sed -n 's/^channel = "\(.*\)"/\1/p' kernel/rust-toolchain.toml)

# Run all the tests, even if some of them fail
test:
	@status=0; \
	$(MAKE) test-crates || status=1; \
	$(MAKE) test-kernel || status=1; \
	exit $$status

# Run the tests of the kernel in QEMU: unit tests (in the source files) and
# integration tests (kernel/tests), without optimizations and with the overflow
# checks and the debug assertions enabled
test-kernel:
	@./scripts/test-kernel.sh

# Run the tests of the kernel in QEMU, with the optimizations of the kernel
test-kernel-release:
	@./scripts/test-kernel.sh --release

# Run the tests of the crates that do not depend on the kernel on the host,
# even if some of them fail
test-crates:
	@status=0; \
	$(MAKE) test-console || status=1; \
	$(MAKE) test-ring || status=1; \
	exit $$status

# Run the tests of the console crate on the host. Only a summary is displayed,
# unless a test fails (see scripts/test-crate.sh).
test-console:
	@TOOLCHAIN=$(TOOLCHAIN) ./scripts/test-crate.sh console

# Run the tests of the ring buffer crate on the host, with all its features.
# Only a summary is displayed, unless a test fails.
test-ring:
	@TOOLCHAIN=$(TOOLCHAIN) ./scripts/test-crate.sh ring --all-features

# Check the formatting and the lints of all the code (kernel with and without
# the debug console, tests, procedural macros, console and ring crates). Any
# clippy warning is turned into an error, like in the continuous integration.
lint:
	cd kernel && cargo fmt --all -- --check
	cd kernel && cargo clippy -- -D warnings
	cd kernel && cargo clippy --features debug-console -- -D warnings
	cd kernel && cargo clippy --tests --features testing -- -D warnings
	cd kernel && cargo clippy -p macros -- -D warnings
	cargo +$(TOOLCHAIN) clippy --manifest-path kernel/crates/console/Cargo.toml \
		--all-targets -- -D warnings
	cargo +$(TOOLCHAIN) clippy --manifest-path kernel/crates/ring/Cargo.toml \
		--all-targets --all-features -- -D warnings

# Clean the intermediate build files
clean:
	cd kernel && cargo clean
	cd user && make clean

# Print help message
help:
	@echo "                                                                    "
	@echo "                       Welcome to Kiwi !                            "
	@echo "                                                                    "
	@echo "This command is work-in-progress but in the future, you will be able"
	@echo "to get some help and information about kiwi and how to build and run"
	@echo "the project                                                         "
	@echo "                                                                    "
