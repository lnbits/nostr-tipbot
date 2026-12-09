.PHONY: build check check-host check-relay package
CARGO ?= cargo
NODE ?= node
PYTHON ?= python3
TARGET = wasm32-wasip2

build:
	$(CARGO) build --locked --release --target $(TARGET)
	cp target/$(TARGET)/release/nostrtipbot.wasm wasm/module.wasm

check:
	$(CARGO) fmt --check
	$(CARGO) test --locked
	$(NODE) --check static/app.js
	$(NODE) --check static/view.js
	$(NODE) --test dev/test/*.test.mjs

check-host: build
	$(PYTHON) -m pytest -o addopts= -q --confcutdir=dev/test dev/test/test_component.py

check-relay: package
	sh dev/integration/run.sh

package: build
	$(PYTHON) dev/package.py
