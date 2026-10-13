# robine-spice — everything audio-related runs in release builds only.
#
# The measurement tools (schematic conversion, comparison with ngspice,
# benchmarks, listening renders, golden fixtures) are in ../robine-wavelab:
#   make -C ../robine-wavelab spice-compare | spice-survey | spice-bench |
#                             spice-golden | spice-convert | spice-listen | judge

.PHONY: all build test fmt clippy clean aidecl-check editor editor-test plugins validate

all: build

build:
	cargo build --release

test:
	cargo fmt --all --check
	cargo clippy --release --all-targets -- -D warnings
	cargo test
	cargo test --release
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps

fmt:
	cargo fmt --all

clippy:
	cargo clippy --release --all-targets -- -D warnings

## The schematic editor (crates/robine-spice-editor), which is not part of
## `make build` and `make test`: it brings a GUI toolkit and a plugin framework.
## Run it standalone, on the schematic SCHEMATIC if given, the circuit running
## at OVERSAMPLING times the sample rate (1, 2, 4 or 8) if given:
##   make editor SCHEMATIC="crates/robine-spice-schematic/tests/fixtures/Big Muff Pi.schx" OVERSAMPLING=4
editor:
	ROBINE_SPICE_SCHEMATIC="$(SCHEMATIC)" ROBINE_SPICE_OVERSAMPLING="$(OVERSAMPLING)" \
		cargo run --release -p robine-spice-editor

editor-test:
	cargo clippy --release -p robine-spice-editor --all-targets -- -D warnings
	cargo test --release -p robine-spice-editor

## CLAP and VST3 bundles in target/bundled (needs `cargo install cargo-nice-plug`)
plugins:
	cargo nice-plug bundle robine-spice-editor --release

## Validate the bundles: clap-validator for the CLAP
## (`cargo install --git https://github.com/free-audio/clap-validator clap-validator`),
## pluginval for the VST3 (`brew install --cask pluginval`), editor window included.
PLUGINVAL ?= /Applications/pluginval.app/Contents/MacOS/pluginval
validate: plugins
	clap-validator validate target/bundled/robine-spice-editor.clap
	$(PLUGINVAL) --validate "$(CURDIR)/target/bundled/robine-spice-editor.vst3" --strictness-level 5

clean:
	cargo clean

## Validate the AI usage declaration (https://ai-declaration.org/)
aidecl-check:
	uvx --from git+https://github.com/ai-declaration/cli.git aidecl --strict validate aidecl.yaml
