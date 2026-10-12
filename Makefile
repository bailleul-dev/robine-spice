# robine-spice — everything audio-related runs in release builds only.

SPICE_LAB := tools/target/release/spice-lab
FIXTURES  := crates/robine-spice/tests/fixtures
CIRCUITS  := circuits
INPUT     ?= ../robine-nam/assets/inputs/Brit - Guitar.wav
# A checkout of https://github.com/dsharlet/LiveSPICE, for `make convert`.
LIVESPICE ?= ../LiveSPICE

.PHONY: all build test tools compare bench golden convert listen fmt clippy clean aidecl-check

all: build tools

## Library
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
	cd tools && cargo fmt --all

clippy:
	cargo clippy --release --all-targets -- -D warnings
	cd tools && cargo clippy --release --all-targets

## Converter, ngspice harness and benchmarks (separate workspace; needs ngspice on PATH to compare)
tools:
	cd tools && cargo build --release

## robine-spice vs ngspice at rising sample rates (exit code != 0 on failure)
compare: tools
	$(SPICE_LAB) compare -c $(CIRCUITS)/mxr-distortion-plus.cir --rates 48000,96000,192000
	$(SPICE_LAB) compare -c $(CIRCUITS)/big-muff-pi.cir --peak 0.2 --rates 48000,96000,192000 \
		--ngspice-reltol 1e-5 --threshold-db -60

## Throughput and cost of a control move
bench: tools
	$(SPICE_LAB) bench -c $(CIRCUITS)/mxr-distortion-plus.cir
	$(SPICE_LAB) bench -c $(CIRCUITS)/big-muff-pi.cir --peak 0.3

## Regenerate the golden fixtures used by `cargo test` (runs ngspice)
golden: tools
	$(SPICE_LAB) golden -c $(CIRCUITS)/mxr-distortion-plus.cir -o $(FIXTURES) --name mxr-distortion-plus
	$(SPICE_LAB) golden -c $(CIRCUITS)/big-muff-pi.cir -o $(FIXTURES) --name big-muff-pi --peak 0.2 --ngspice-reltol 1e-5

## Regenerate the netlists in circuits/ from the LiveSPICE schematics
convert: tools
	$(SPICE_LAB) convert "$(LIVESPICE)/Tests/Examples/MXR Distortion +.schx" -o $(CIRCUITS)/mxr-distortion-plus.cir
	$(SPICE_LAB) convert "$(LIVESPICE)/Tests/Examples/Big Muff Pi.schx" -o $(CIRCUITS)/big-muff-pi.cir

## WAVs to hear, in target/listen
listen: tools
	mkdir -p target/listen
	$(SPICE_LAB) render -c $(CIRCUITS)/mxr-distortion-plus.cir -i "$(INPUT)" -o target/listen/distortion-plus.wav --volts 0.5 --set Drive=0.7 --gain-db 9
	$(SPICE_LAB) render -c $(CIRCUITS)/big-muff-pi.cir -i "$(INPUT)" -o target/listen/big-muff.wav --volts 0.3 --set Sustain=0.7 --set Volume=1

clean:
	cargo clean
	cd tools && cargo clean

## Validate the AI usage declaration (https://ai-declaration.org/)
aidecl-check:
	uvx --from git+https://github.com/ai-declaration/cli.git aidecl --strict validate aidecl.yaml
