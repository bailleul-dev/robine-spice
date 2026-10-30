---
name: circuit-grader
description: Grade a robine-spice circuit with a medal from tin to platinum (or none: unknown, broken) by how far it is proved to model its pedal — measure the solver against ngspice, move its controls, compare it with a real device (a NAM capture) at several settings, record the evidence, and read why a grade is what it is. Use when asked to grade, re-grade, evaluate or "note" a circuit or model, to raise a grade, to explain one, to add a comparison with a capture, or after a netlist changed and its grade is stale.
---

# Grading a circuit

A grade says **how far a model is known to be right**, not how good it
sounds. The rubric is `circuits/GRADES.md`; the grades and the evidence they
are made from are `circuits/grades.json`. Read the rubric before explaining
a grade to anyone: the point of the medal is what it refuses to claim.

Grading is driven from this repository, by `make grade-measure`,
`grade-device`, `grade-check` and `grade-table`. They call `spice-lab grade`
in the sibling repository `../robine-wavelab`, which also has the
measurement tools. Rating is a pure function of the evidence
(`crates/spice-lab/src/rating.rs` there).

## Rules

* **Never edit `grades.json`, or the `* grade:` lines of a netlist, by
  hand.** A grade is computed and written by the tool. `spice-lab grade
  rate --check` fails if one was edited.
* **Never change a netlist to raise a grade.** A circuit that disagrees with
  its pedal has a cause: a wrong value read off the schematic, a missing
  wire, a component behaving differently from its model. Find it in the
  behaviour of the parts and the wiring, as the `pedal-creator` skill says.
  Moving a value until a number improves proves nothing and the next
  setting will show it.
* **A grade only goes up by new evidence**: a comparison with a real device
  at another setting. Never by loosening the rubric. Changing the rubric is
  a decision for the maintainer: it means editing `rating.rs` and
  `GRADES.md` together and bumping `RUBRIC`, and rating everything again.
* **Report what moved.** After any run, say which circuits changed grade,
  from what to what, and why (the `reason` field says what holds a grade
  down).
* **A comparison with a device records what was compared**: the capture, by
  a name a reader can find again, and the settings of the pedal when it was
  captured. If you do not know the settings of the capture, you do not know
  which setting of the circuit to compare it to: stop and ask.

## What you need

* `ngspice` on `PATH` (`measure` only; the rating and `--no-ngspice` do not
  need it).
* `../robine-wavelab` built in release (`make build` there). For the
  perceptual grade, `make peaq` too (GStreamer).
* For a device comparison, a capture of the real pedal (`.nam`) and its
  settings. `../robine-nam/assets` has the guitar takes.

## 1. See where things stand

```sh
make grade-check                 # are the stored grades what their evidence gives?
grep -A1 '^\* grade' circuits/<circuit>.cir
```

`(stale)` means the netlist changed since it was measured: the grade is a
claim about an older file. `unknown` with "never measured" means run step 2;
`unknown` with "never compared" means the solver is fine and nobody has
looked at the rest.

## 2. Measure the machine-checkable part

```sh
make grade-measure ONLY="big-muff-pi fuzz-face"
```

It runs the circuit for a second (builds, finite, how many samples Newton
gave up on, ns per sample), compares it with ngspice at 48 and 192 kHz, and
moves each control to 0, 0.5 and 1 (healthy and within -20 dB of ngspice).
Controls make it slow: ngspice runs three times per control. It keeps the
comparisons with a device already recorded.

* `broken` here is a finding, not a verdict to hide: read the reason (does not
  build, not finite, unconverged samples) and find the cause in the
  netlist. An unconverged sample at a control position is usually a
  component pushed outside its model, or a node with nothing to hold it.
* A circuit whose ngspice distance is poor (tin) is worth the same
  attention before any device comparison: the solver is not yet right. At a
  higher rate the distance falls; if it does not, suspect the model of a
  device, not the discretisation.

## 3. Compare with the real device

This is the only way past bronze. One capture is one setting, and it counts
only when it is close on its own (error-to-signal -10 dB or better, PEAQ -2
or better): silver needs one, gold three, platinum five, at settings that
differ.

For each setting:

```sh
make -C ../robine-wavelab build
W=../robine-wavelab/target/release; OUT=../robine-wavelab/out/grade/<circuit>-<setting>; mkdir -p $OUT
$W/wavelab probe -o $OUT/probe.wav
$W/nam-lab render -m <capture.nam> -i $OUT/probe.wav -o $OUT/reference.wav
$W/spice-lab render -c circuits/<circuit>.cir -i $OUT/probe.wav \
    -o $OUT/candidate.wav --volts <V> --set <Control>=<value> ...
$W/wavelab judge -r $OUT/reference.wav -c $OUT/candidate.wav     # read it
# the same on a guitar take, then:
$W/wavelab null -r $OUT/reference-guitar.wav -c $OUT/candidate-guitar.wav \
    --peaq --json > $OUT/null.json
make grade-device CIRCUIT=<circuit>.cir CAPTURE="<capture, where from>" \
    SET="<Control>=<value> ..." NULL=$OUT/null.json
```

* **Level.** `--volts` is the voltage at the circuit input for a full-scale
  sample; the NAM capture was made at some input level. The two must see
  the same signal: use the level the capture was recorded at, not the one
  that makes the numbers look better. `null` removes the overall gain and
  reports it (`gain_db`); a large one is a finding about the level, or the
  output stage, or the capture.
* **Settings.** `--set` takes positions from 0 to 1 of the circuit's
  controls. Give the settings of the pedal when it was captured, as the
  rotation of each knob: "5" on a 0–10 knob is 0.5, whatever its taper,
  because the netlist's `taper=` turns the rotation into the share of the
  track (`log` is an "A" pot, 10 % at half rotation, from the CTS 450G
  datasheet; `antilog` its mirror). Never put a knob through a taper
  yourself as well: the taper would count twice. Controls
  you leave out stay at the netlist default, so name every control the
  capture fixed.
* **What a poor result is.** Read `judge` before the numbers: it names the
  criterion (frequency response, dynamics, harmonics, attack, recovery) that
  disagrees, which points at a part of the circuit. Do not record a
  comparison you have not understood and call it done; but do record a
  poor one once you have: a low medal with a reason is more useful than an
  absent comparison, and it is the honest state.
* **What cannot be concluded.** A NAM capture has its own noise floor
  (around -36 dB below full scale for a typical one) and its own level
  dependence; differences below that are not the circuit's. A capture of
  another production run of the pedal is a different pedal.

## 4. Publish

```sh
make grade-table      # rate again, write the grades into the netlists and circuits/README.md
```

Commit `circuits/grades.json`, `circuits/README.md` and the netlists in `robine-spice`,
with the tool changes, if any, in `robine-wavelab`. Say which circuits
moved.

## When the tool itself is wrong

The rating is code with tests (`cargo test -p spice-lab`). If a grade looks
wrong, work out whether the **evidence** is wrong (a measurement that did
not mean what it was taken for) or the **rubric** is (a ramp that scores
a real difference as nothing). The first is fixed by measuring again; the
second is for the maintainer, with a case that shows it.
