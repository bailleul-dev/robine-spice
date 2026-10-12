# robine-spice — everything audio-related runs in release builds only.

SPICE_LAB := tools/target/release/spice-lab
FIXTURES  := crates/robine-spice/tests/fixtures
CIRCUITS  := circuits
INPUT     ?= ../robine-nam/assets/inputs/Brit - Guitar.wav
# A checkout of https://github.com/dsharlet/LiveSPICE, for `make convert`.
LIVESPICE ?= ../LiveSPICE

.PHONY: all build test tools peaq compare survey bench golden convert listen judge fmt clippy clean aidecl-check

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

## WAVs to hear, in target/listen: one per circuit (the Fuzz Face also behind a
## guitar and behind a buffer), each normalised to -1 dBFS.
## The amplifiers come out raw (no cabinet), and the Phase 90 does not sweep
## (see circuits/README.md).
RENDER = $(SPICE_LAB) render -i "$(INPUT)" --normalize
LISTEN = target/listen
listen: tools
	mkdir -p $(LISTEN)
	$(RENDER) -c $(CIRCUITS)/mxr-distortion-plus.cir -o $(LISTEN)/distortion-plus.wav --volts 0.5 --set Drive=0.7
	$(RENDER) -c $(CIRCUITS)/big-muff-pi.cir -o $(LISTEN)/big-muff.wav --volts 0.3 --set Sustain=0.7
	$(RENDER) -c $(CIRCUITS)/pro-co-rat.cir -o $(LISTEN)/rat.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/fuzz-face.cir -o $(LISTEN)/fuzz-face.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/fuzz-face.cir -o $(LISTEN)/fuzz-face-guitar.wav --volts 0.3 --source single-coil
	$(RENDER) -c $(CIRCUITS)/fuzz-face.cir -o $(LISTEN)/fuzz-face-guitar-volume-down.wav --volts 0.3 --source single-coil --set Guitar.Volume=0.6
	$(RENDER) -c $(CIRCUITS)/fuzz-face.cir -o $(LISTEN)/fuzz-face-buffer.wav --volts 0.3 --source buffer
	$(RENDER) -c $(CIRCUITS)/boss-super-overdrive-sd-1.cir -o $(LISTEN)/sd-1.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/marshall-blues-breaker.cir -o $(LISTEN)/blues-breaker.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/orange-squeezer-compressor.cir -o $(LISTEN)/orange-squeezer.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/mxr-phase-90-sweeping.cir -o $(LISTEN)/phase-90.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/dunlop-cry-baby-gcb-95.cir -o $(LISTEN)/cry-baby.wav --volts 0.3 --sweep Filter=0.05:0.95:1.2
	$(RENDER) -c $(CIRCUITS)/59-bassman-preamp-plus-tone-stack.cir -o $(LISTEN)/bassman-preamp.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/marshall-jcm800-2203-preamp.cir -o $(LISTEN)/jcm800-preamp.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/marshall-jcm800-2203-preamp-modded.cir -o $(LISTEN)/jcm800-preamp-modded.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/marshall-jcm2000-dsl-preamp.cir -o $(LISTEN)/jcm2000-preamp.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/orange-rockerverb-50-preamp.cir -o $(LISTEN)/rockerverb-preamp.wav --volts 0.3
	$(RENDER) -c $(CIRCUITS)/fender-5e3.cir -o $(LISTEN)/fender-5e3.wav --volts 0.3

## GstPEAQ, for the perceptual grade of `spice-lab null --peaq` and `make judge`.
## Needs GStreamer and pkg-config installed first:
##   macOS:  brew install gstreamer pkgconf
##   Debian: apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good
## Fetched at a pinned commit and built inside tools/peaq; nothing is installed elsewhere.
PEAQ := tools/peaq/build/peaq
peaq: $(PEAQ)
$(PEAQ): tools/peaq/setup.sh
	tools/peaq/setup.sh

## Do two circuits behave alike? make judge REF=circuits/a.cir CAND=circuits/b.cir
## Criteria on a probe signal (frequency response, dynamics, harmonics, attack,
## recovery), then a null test on the guitar take: error-to-signal ratio,
## noise-to-mask ratio and PEAQ grade (exit code != 0 if the difference rises
## above the mask or the grade falls below MIN_ODG).
## For anything else than a circuit, pass target/judge/probe.wav through it and
## run `spice-lab judge -r reference.wav -c candidate.wav`.
VOLTS ?= 0.5
MIN_ODG ?= -0.5
judge: tools peaq
	mkdir -p target/judge
	$(SPICE_LAB) probe -o target/judge/probe.wav
	$(SPICE_LAB) render -c "$(REF)" -i target/judge/probe.wav -o target/judge/reference.wav --volts $(VOLTS)
	$(SPICE_LAB) render -c "$(CAND)" -i target/judge/probe.wav -o target/judge/candidate.wav --volts $(VOLTS)
	-$(SPICE_LAB) judge -r target/judge/reference.wav -c target/judge/candidate.wav
	$(SPICE_LAB) render -c "$(REF)" -i "$(INPUT)" -o target/judge/reference-guitar.wav --volts $(VOLTS)
	$(SPICE_LAB) render -c "$(CAND)" -i "$(INPUT)" -o target/judge/candidate-guitar.wav --volts $(VOLTS)
	$(SPICE_LAB) null -r target/judge/reference-guitar.wav -c target/judge/candidate-guitar.wav --inaudible --min-odg $(MIN_ODG)

clean:
	cargo clean
	cd tools && cargo clean

## Validate the AI usage declaration (https://ai-declaration.org/)
aidecl-check:
	uvx --from git+https://github.com/ai-declaration/cli.git aidecl --strict validate aidecl.yaml
