# robine-spice — everything audio-related runs in release builds only.

SPICE_LAB := tools/target/release/spice-lab
FIXTURES  := crates/robine-spice/tests/fixtures
CIRCUITS  := circuits
INPUT     ?= ../robine-nam/assets/inputs/Brit - Guitar.wav
# A checkout of https://github.com/dsharlet/LiveSPICE, for `make convert`.
LIVESPICE ?= ../LiveSPICE

.PHONY: all build test tools compare survey bench golden convert listen fmt clippy clean aidecl-check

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

## Every circuit in circuits/: does it run, how fast, how far from ngspice (slow)
survey: tools
	$(SPICE_LAB) survey $(CIRCUITS)

## Regenerate the golden fixtures used by `cargo test` (runs ngspice)
GOLDEN = $(SPICE_LAB) golden -o $(FIXTURES)
golden: tools
	$(GOLDEN) -c $(CIRCUITS)/mxr-distortion-plus.cir --name mxr-distortion-plus
	$(GOLDEN) -c $(CIRCUITS)/big-muff-pi.cir --name big-muff-pi --peak 0.2 --ngspice-reltol 1e-5
	$(GOLDEN) -c $(CIRCUITS)/pro-co-rat.cir --name pro-co-rat --peak 0.3 --ngspice-reltol 1e-5
	$(GOLDEN) -c $(CIRCUITS)/marshall-jcm800-2203-preamp.cir --name marshall-jcm800-2203-preamp --peak 0.2 --ngspice-reltol 1e-5
	$(GOLDEN) -c $(CIRCUITS)/fender-5e3.cir --name fender-5e3 --peak 0.5 --seconds 0.02 --ngspice-reltol 1e-5

## Regenerate the netlists in circuits/ from the LiveSPICE schematics
convert: tools
	tools/convert-livespice.sh "$(LIVESPICE)" $(CIRCUITS)

## WAVs to hear, in target/listen
RENDER = $(SPICE_LAB) render -i "$(INPUT)"
listen: tools
	mkdir -p target/listen
	$(RENDER) -c $(CIRCUITS)/mxr-distortion-plus.cir -o target/listen/distortion-plus.wav --volts 0.5 --set Drive=0.7 --gain-db 9
	$(RENDER) -c $(CIRCUITS)/big-muff-pi.cir -o target/listen/big-muff.wav --volts 0.3 --set Sustain=0.7 --set Volume=1
	$(RENDER) -c $(CIRCUITS)/pro-co-rat.cir -o target/listen/rat.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/fuzz-face.cir -o target/listen/fuzz-face.wav --volts 0.3 --gain-db 12
	$(RENDER) -c $(CIRCUITS)/marshall-jcm800-2203-preamp.cir -o target/listen/jcm800-preamp.wav --volts 0.3 --gain-db -30
	$(RENDER) -c $(CIRCUITS)/fender-5e3.cir -o target/listen/fender-5e3.wav --volts 0.3 --gain-db -30

clean:
	cargo clean
	cd tools && cargo clean

## Validate the AI usage declaration (https://ai-declaration.org/)
aidecl-check:
	uvx --from git+https://github.com/ai-declaration/cli.git aidecl --strict validate aidecl.yaml
