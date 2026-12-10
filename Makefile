.PHONY: build check check-rust check-js check-host check-relay test-component test-relay package
CARGO ?= cargo
NODE ?= node
PYTHON ?= python3
TARGET = wasm32-wasip2

build:
	$(CARGO) build --locked --release --target $(TARGET)
	cp target/$(TARGET)/release/nostrtipbot.wasm wasm/module.wasm

check: check-rust check-js

check-rust:
	$(CARGO) fmt --check
	$(CARGO) test --locked

check-js:
	$(NODE) --check static/app.js
	$(NODE) --check static/view.js
	$(NODE) --test dev/test/*.test.mjs

check-host: build
	$(MAKE) test-component

test-component:
	$(PYTHON) -m pytest -o addopts= -q --confcutdir=dev/test dev/test/test_component.py

check-relay: package
	$(MAKE) test-relay

test-relay:
	sh dev/integration/run.sh

package: build
	$(PYTHON) dev/package.py
