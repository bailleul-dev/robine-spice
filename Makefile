# robine-spice — everything audio-related runs in release builds only.
#
# The measurement tools (schematic conversion, comparison with ngspice,
# benchmarks, listening renders, golden fixtures) are in ../robine-wavelab:
#   make -C ../robine-wavelab spice-compare | spice-survey | spice-bench |
#                             spice-golden | spice-convert | spice-listen | judge

.PHONY: all build test fmt clippy clean aidecl-check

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

clean:
	cargo clean

## Validate the AI usage declaration (https://ai-declaration.org/)
aidecl-check:
	uvx --from git+https://github.com/ai-declaration/cli.git aidecl --strict validate aidecl.yaml
