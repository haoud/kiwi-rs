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
	$(MAKE) test-console || status=1; \
	$(MAKE) test-kernel || status=1; \
	exit $$status

# Run the tests of the kernel in QEMU: unit tests (in the source files) and
# integration tests (kernel/tests), without optimizations and with the overflow
# checks and the debug assertions enabled
test-kernel:
	cd kernel && cargo test --no-fail-fast

# Run the tests of the kernel in QEMU, with the optimizations of the kernel
test-kernel-release:
	cd kernel && cargo test --release --no-fail-fast

# Run the tests of the console crate on the host. They are run from the root
# of the repository so that the configuration of the kernel (target and
# build-std) does not apply.
test-console:
	cargo +$(TOOLCHAIN) test --manifest-path kernel/crates/console/Cargo.toml

# Check the formatting and the lints of all the code (kernel with and without
# the debug console, tests, procedural macros and console crate). Any clippy
# warning is turned into an error, like in the continuous integration.
lint:
	cd kernel && cargo fmt --all -- --check
	cd kernel && cargo clippy -- -D warnings
	cd kernel && cargo clippy --features debug-console -- -D warnings
	cd kernel && cargo clippy --tests --features testing -- -D warnings
	cd kernel && cargo clippy -p macros -- -D warnings
	cargo +$(TOOLCHAIN) clippy --manifest-path kernel/crates/console/Cargo.toml \
		--all-targets -- -D warnings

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
