# Grades

Each circuit has a grade: a medal, from `tin` to `platinum`, or none
(`unknown`, `broken`). It says how far the
model is known to be right, not how good the pedal sounds: a grade is what
has been measured, and what has not been measured leaves the grade where it
is. The table is in [README.md](README.md#grades). The grade is written in
the netlist itself, as two comment lines after its title, so that it travels
with the file when the app copies it:

```
Fuzz Face
* grade: unknown
* grade-why: not measured
```

The numbers it comes from are in [`grades.json`](grades.json). The two lines
are written by `spice-lab grade`, never by hand, and are left out of the
netlist's hash. `spice-lab convert` rewrites a netlist without them: rate
again afterwards.

| grade | what it says |
|:-----:|--------------|
| `unknown` | No medal. Nothing has proved or disproved it. Either it was never measured, or it runs clean and was never compared with anything. |
| `broken` | No medal. The netlist does not build, the output is not finite, or Newton is left unconverged on some samples. |
| `tin` | It runs, and its score is under 40: far from ngspice, or far from a real device at the settings compared. |
| `bronze` | The solver is right: it agrees with ngspice. Nothing shows the netlist is the pedal. **This is the most a circuit gets without a setting close to a real device.** |
| `silver` | Close to a real device at one setting. |
| `gold` | Close to a real device at three distinct settings. |
| `platinum` | Close to a real device at five distinct settings. |

Tin comes below bronze because bronze is copper and tin: the base metal of
the alloy, not yet the alloy.

A grade is the lesser of two things: the **score** of the evidence, and the
**ceiling** the evidence allows. The score alone would let a circuit that
agrees perfectly with ngspice reach platinum, and it would then say nothing
of whether the pedal is modelled; the ceiling is what keeps the medal honest.

## The score

From 0 to 100, from the axes that have evidence, weighted and renormalised
over those axes (an axis nobody measured neither helps nor hurts).
A circuit ngspice cannot express has no ngspice axis, and no controls
axis either: a delay line swept by a voltage (a chorus, a tape's wow) is
written for ngspice with a fixed length, and comparing with that would be
comparing with another circuit.

| axis | weight | what it is | scores 0 | scores 1 |
|------|-------:|------------|---------:|---------:|
| ngspice | 25 % | distance from ngspice on the same flattened deck, in dB relative to the AC part of the output; the mean of 48 kHz and 192 kHz | -20 dB | -60 dB |
| controls | 15 % | the share of controls that agree with ngspice (-20 dB or better, at 48 kHz) and stay healthy with the control at 0, 0.5 and 1 | none | all |
| device | 60 % | the mean over the comparisons with a real device, each the mean of the three below | | |

For one comparison with a real device (a capture of it, reamped through
`nam-lab`, against the circuit at the same setting, as `wavelab null`
measures it):

| measure | scores 0 | scores 1 |
|---------|---------:|---------:|
| error-to-signal ratio, pre-emphasised | -10 dB | -35 dB |
| share of frames where the difference is under the ear's masking threshold | none | all |
| PEAQ objective difference grade, when `--peaq` was asked | -3.5 | -0.5 |

The score gives a medal from tin up: below 40 is tin, then bronze from 40,
silver from 60, gold from 80, platinum from 92. `broken` comes only from the
solver.

## The ceiling

| settings close to a real device | the grade cannot be above |
|--------------------------------:|:-------------------------:|
| 0 | bronze |
| 1 or 2 | silver |
| 3 or 4 | gold |
| 5 or more | platinum |

A setting counts only when its comparison, on its own, is **close**: an
error-to-signal ratio (pre-emphasised) of -10 dB or better, and a PEAQ grade
of -2 or better when PEAQ was measured. A setting compared but not close
still counts in the score, and does not raise the ceiling: a circuit
compared at many settings, and far at each, is not shown to be the pedal.

Settings are distinct control positions: the same setting measured against
three captures is one setting. A comparison names its capture, so that a
reader can find it again. A capture is one setting of one device, so
recording the same capture again replaces its earlier comparison, also
when the circuit is set otherwise for it (a knob read again through a
corrected taper).

A setting is given as the rotation of each control, from 0 to 1: a knob at
"5" of 10 is 0.5, whatever its taper. The netlist's taper turns the
rotation into the share of the track; `log` is an "A" pot, 10 % of the track
at half rotation (the CTS 450G datasheet), and `antilog` is its mirror.

## What a grade does not say

* **The circuit is not the schematic of the pedal.** Components were read off
  a schematic, by LiveSPICE's authors or by hand; only a comparison with a
  device shows that the schematic and the wiring are right, which is what the
  ceiling is for.
* **A capture is itself one device at one setting and one level.** A NAM
  capture has its own error, and a pedal from another production run is
  another pedal. The grade says the circuit is as close as the capture lets
  anyone tell.
* **No axis is aliasing or cost.** Aliasing is measured by `spice-lab alias`
  and cost by `spice-lab bench` and the survey; neither is part of the
  grade yet.
* **The weights and ramps are judgments**, written down so that they can be
  argued with. Changing one means bumping `RUBRIC` in
  `robine-wavelab/crates/spice-lab/src/rating.rs`, and rating again.

## Staleness

Each piece of evidence carries the hash of the netlist it was measured on.
When a netlist changes, its grade is shown `(stale)` until it is measured
again, because the grade is a claim about the old file.

## How a grade is made

The grading is driven from this repository; the tools are in
[robine-wavelab](https://github.com/bailleul-dev/robine-wavelab), the
procedure is the `circuit-grader` skill of this repository.

```sh
make grade-measure ONLY=big-muff-pi   # solver, ngspice, controls (needs ngspice)
make grade-device  ...                # a comparison with a real device
make grade-check                      # the stored grades are what the evidence gives
make grade-table                      # the table of the README
```

Only the first two add evidence; `make grade-table` writes the grade lines into the netlists. The rating is a function of the evidence
(`crates/spice-lab/src/rating.rs`, tested without ngspice), so a grade cannot
be edited by hand: `spice-lab grade rate --check` fails if one is, or if a netlist
does not carry the grade its entry gives.

## Where the first grades come from

Every circuit starts `unknown`: grades were introduced before anything was
measured for them. The survey table of [README.md](README.md#what-was-measured)
holds numbers from before grades existed, and they were not entered as
evidence. `grade measure` is what takes a circuit out of `unknown`, and a
close comparison with a real device is what takes it past bronze.
