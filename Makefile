BIN := ramchk
DIST := dist

.PHONY: build release universal linux install test clean

build:              ## debug build
	cargo build

release:            ## optimized build for this machine
	cargo build --release
	mkdir -p $(DIST) && cp target/release/$(BIN) $(DIST)/$(BIN)

universal:          ## one macOS binary for Apple Silicon + Intel
	rustup target add aarch64-apple-darwin x86_64-apple-darwin
	cargo build --release --target aarch64-apple-darwin
	cargo build --release --target x86_64-apple-darwin
	mkdir -p $(DIST)
	lipo -create -output $(DIST)/$(BIN)-macos-universal \
		target/aarch64-apple-darwin/release/$(BIN) \
		target/x86_64-apple-darwin/release/$(BIN)

linux:              ## static Linux binary (x86_64 + arm64), built in Docker
	mkdir -p $(DIST)
	for arch in amd64 arm64; do \
		docker run --rm --platform linux/$$arch -v "$$PWD":/src -w /src \
			-v ramchk-cargo-$$arch:/usr/local/cargo/registry \
			rust:1.90-alpine sh -c 'apk add -q musl-dev && cargo build --release --target-dir /tmp/t && cp /tmp/t/release/$(BIN) dist/$(BIN)-linux-'$$arch; \
	done

install:            ## install into ~/.cargo/bin
	cargo install --path .

test:
	cargo test

clean:
	cargo clean
	rm -rf $(DIST)
