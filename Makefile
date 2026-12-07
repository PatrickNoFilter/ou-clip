# Convenience targets; ./install.sh does the real installation.

.PHONY: build release check test smoke install-user install clean

build:
	cargo build

release:
	cargo build --release

check:
	cargo check --all-targets

test:
	cargo test

smoke:
	./scripts/smoke-test.sh

install-user:
	./install.sh --user

install:
	sudo ./install.sh

clean:
	cargo clean
