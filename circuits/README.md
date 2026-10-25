# Circuits

57 netlists in the dialect documented in the `robine-spice` crate. Twelve are
written by hand (see [the Phase 90](#the-phase-90-and-its-oscillator),
[the powered Distortion +](#the-distortion--on-a-real-supply),
[the Klon Centaur](#the-klon-centaur),
[the delay and the reverb](#a-delay-and-a-reverb),
[the tremolo and the chorus](#a-tremolo-and-a-chorus),
[the MOSFET overdrive and the treble booster](#a-mosfet-overdrive-and-a-treble-booster) and
[the ambient board](#an-ambient-board));
the other 45 are converted by `spice-lab convert` (`make spice-convert` in
[robine-wavelab](https://github.com/bailleul-dev/robine-wavelab)) from the
test schematics of
[LiveSPICE](https://github.com/dsharlet/LiveSPICE) at commit `b2a4bb0`:
`Tests/Examples` and `Tests/Unstable` at the top level, the small building
blocks of `Tests/Circuits` in `basics/`. LiveSPICE is MIT licensed, copyright
(c) 2013 Dillon Sharlet; the component values and the op-amp macro-model are
its work.

## What was measured

`spice-lab survey circuits` (`make spice-survey` in robine-wavelab), Apple M1, 2026-10-12, netlist
control positions, 0.5 V peak test signal:

* `ns/sample`, `CPU %`: one second at 48 kHz, one core;
* `unconverged`: samples for which Newton hit its iteration cap;
* `vs ngspice`: RMS difference from ngspice 46 on the same flattened deck,
  relative to the AC part of the output, over 20 ms. It is this library's
  discretisation error and falls as the rate rises; circuits without
  capacitors or inductors sit at the precision of the 32-bit samples.

| circuit | ports | states | controls | ns/sample | CPU % | unconverged | output RMS V | vs ngspice 48 kHz | vs ngspice 192 kHz |
|---------|------:|-------:|---------:|----------:|------:|------------:|-------------:|---:|---:|
| 59-bassman-preamp-plus-tone-stack | 6 | 6 | 4 | 2131 | 10.23 | 0 | 30.7892 | -59.2 dB | -82.2 dB |
| big-muff-pi | 10 | 13 | 3 | 2004 | 9.62 | 0 | 0.1805 | -37.5 dB | -55.6 dB |
| boss-super-overdrive-sd-1 | 3 | 7 | 3 | 426 | 2.05 | 0 | 0.3570 | -34.9 dB | -59.0 dB |
| bridge-rectifier | 4 | 0 | 0 | 390 | 1.87 | 0 | 0.0777 | -138.0 dB | -139.1 dB |
| common-cathode-triode-amplifier | 2 | 4 | 0 | 461 | 2.21 | 0 | 5.8481 | -53.8 dB | -72.4 dB |
| common-emitter-transistor-amplifier | 2 | 3 | 0 | 360 | 1.73 | 0 | 2.5694 | -39.5 dB | -66.2 dB |
| dunlop-cry-baby-gcb-95 | 6 | 8 | 1 | 613 | 2.94 | 0 | 0.1204 | -56.6 dB | -80.6 dB |
| fender-5e3 | 12 | 15 | 3 | 4667 | 22.40 | 0 | 19.7977 | -27.1 dB | -52.8 dB |
| fuzz-face | 4 | 3 | 2 | 520 | 2.50 | 0 | 0.0393 | -44.3 dB | -54.9 dB |
| ibanez-tube-screamer-ts-9 | 1 | 6 | 3 | 237 | 1.14 | 0 | 0.1746 | -39.8 dB | -63.7 dB |
| klon-centaur | 9 | 20 | 3 | 1602 | 7.69 | 0 | 0.4447 | -52.8 dB | -76.8 dB |
| marshall-blues-breaker | 4 | 8 | 3 | 521 | 2.50 | 0 | 0.1406 | -45.0 dB | -69.1 dB |
| marshall-jcm2000-dsl-preamp | 8 | 15 | 5 | 3016 | 14.47 | 0 | 11.2443 | -28.6 dB | -51.3 dB |
| marshall-jcm800-2203-preamp-modded | 8 | 17 | 6 | 2961 | 14.21 | 0 | 14.5078 | -40.5 dB | -64.5 dB |
| marshall-jcm800-2203-preamp | 8 | 11 | 5 | 2919 | 14.01 | 0 | 15.1415 | -36.0 dB | -59.6 dB |
| mxr-distortion-plus | 3 | 6 | 2 | 345 | 1.66 | 0 | 0.1257 | -52.9 dB | -75.1 dB |
| mxr-distortion-plus-powered | 5 | 8 | 2 | 930 | 4.47 | 0 | 0.1257 | -52.9 dB | -75.1 dB |
| mxr-phase-90 | 12 | 10 | 2 | 1643 | 7.89 | 0 | 0.1011 | -68.8 dB | -91.9 dB |
| mxr-phase-90-sweeping | 12 | 10 | 2 | 2217 | 10.64 | 0 | 0.0986 | -46.3 dB | -70.5 dB |
| orange-rockerverb-50-preamp | 8 | 15 | 6 | 2940 | 14.11 | 0 | 13.7635 | -25.6 dB | -55.7 dB |
| orange-squeezer-compressor | 5 | 8 | 2 | 525 | 2.52 | 0 | 0.2685 | -68.5 dB | -69.9 dB |
| passive-1storder-lowpass-rc | 0 | 1 | 0 | 11 | 0.05 | 0 | 0.0859 | -88.8 dB | -111.8 dB |
| pro-co-rat | 5 | 10 | 3 | 875 | 4.20 | 0 | 0.1177 | -31.3 dB | -60.7 dB |
| robine-analog-delay | 1 | 4 | 3 | 180 | 0.87 | 0 | 0.1070 | -67.8 dB | -91.8 dB |
| robine-chorus | 0 | 4 | 4 | 88 | 0.42 | 0 | 0.0506 | not comparable | not comparable |
| robine-mosfet-overdrive | 6 | 2 | 2 | 960 | 4.61 | 0 | 0.2285 | -115.4 dB | -114.6 dB |
| robine-plate-reverb | 0 | 3 | 4 | 210 | 1.01 | 0 | 0.0723 | -70.7 dB | timeout |
| robine-treble-booster | 2 | 3 | 1 | 491 | 2.36 | 0 | 0.9245 | -41.9 dB | -66.4 dB |
| robine-tremolo | 2 | 0 | 2 | 143 | 0.68 | 0 | 0.1018 | -151.9 dB | -151.7 dB |
| triode-stage | 2 | 4 | 1 | 469 | 2.25 | 0 | 2.1098 | -54.5 dB | -75.7 dB |
| basics/59-bassman-preamp | 6 | 3 | 1 | 1526 | 7.33 | 0 | 53.4515 | -89.2 dB | -89.1 dB |
| basics/59-bassman-tone-stack | 0 | 3 | 3 | 19 | 0.09 | 0 | 0.0751 | -60.2 dB | -84.2 dB |
| basics/active-1storder-highpass-rc | 0 | 2 | 0 | 15 | 0.07 | 0 | 0.0391 | -50.3 dB | -68.9 dB |
| basics/active-1storder-lowpass-rc | 0 | 2 | 0 | 15 | 0.07 | 0 | 0.0859 | -76.5 dB | -88.8 dB |
| basics/diode-rectifier | 4 | 0 | 0 | 400 | 1.92 | 0 | 0.0777 | -137.9 dB | -139.1 dB |
| basics/floating-diode-clipper | 1 | 0 | 0 | 122 | 0.59 | 0 | 0.1258 | -151.7 dB | -151.8 dB |
| basics/floating-input | 0 | 0 | 0 | 13 | 0.06 | 0 | 0.2502 | -151.7 dB | -151.5 dB |
| basics/floating-voltage-source | 0 | 0 | 0 | 14 | 0.07 | 0 | 0.2502 | -151.7 dB | -151.5 dB |
| basics/half-rectifier | 1 | 0 | 0 | 142 | 0.68 | 0 | 0.5694 | -135.1 dB | -139.3 dB |
| basics/jfet | 2 | 1 | 0 | 218 | 1.05 | 0 | 0.2704 | -119.2 dB | -120.3 dB |
| basics/op-amp-inverting | 2 | 1 | 0 | 244 | 1.17 | 0 | 0.4649 | -54.9 dB | -75.0 dB |
| basics/op-amp-non-inverting | 2 | 1 | 0 | 279 | 1.34 | 0 | 2.9101 | -38.3 dB | -66.5 dB |
| basics/op-amp-saturation | 2 | 1 | 0 | 193 | 0.93 | 0 | 8.7728 | -49.0 dB | -75.0 dB |
| basics/parallel-capacitors-1 | 0 | 2 | 0 | 14 | 0.07 | 0 | 0.0530 | -63.3 dB | -87.1 dB |
| basics/parallel-capacitors-2 | 0 | 2 | 0 | 14 | 0.07 | 0 | 0.0530 | -63.3 dB | -87.1 dB |
| basics/passive-1storder-highpass-rc | 0 | 1 | 0 | 12 | 0.06 | 0 | 0.0390 | -51.9 dB | -75.9 dB |
| basics/passive-1storder-lowpass-rl | 0 | 1 | 0 | 11 | 0.05 | 0 | 0.0859 | -88.8 dB | -111.8 dB |
| basics/passive-2ndorder-bandpass-rlc | 0 | 2 | 0 | 14 | 0.07 | 0 | 0.0752 | -48.4 dB | -72.4 dB |
| basics/passive-2ndorder-lowpass-rc | 0 | 2 | 0 | 14 | 0.07 | 0 | 0.0479 | -86.7 dB | -110.4 dB |
| basics/passive-2ndorder-lowpass-rlc | 0 | 2 | 0 | 15 | 0.07 | 0 | 0.0119 | -92.6 dB | -116.0 dB |
| basics/rectifier | 2 | 0 | 0 | 231 | 1.11 | 0 | 0.2127 | -143.9 dB | -146.3 dB |
| basics/sp3t | 0 | 2 | 0 | 15 | 0.07 | 0 | 0.0616 | -56.3 dB | -80.3 dB |
| basics/spdt | 0 | 2 | 0 | 16 | 0.08 | 0 | 0.0616 | -56.3 dB | -80.3 dB |
| basics/transformer | 0 | 0 | 0 | 6 | 0.03 | 0 | 1.2586 | -152.0 dB | -152.0 dB |

The six rows added on 2026-10-13 (the two `floating-*` basics and the four
`robine-*` circuits of the last two sections) were measured that day, on the
same machine, and the `klon-centaur` row on 2026-10-14. The chorus is not
comparable: SPICE has no delay line whose
time moves, so the deck given to ngspice leaves the sweep out.

`cargo test` runs every one of these at its netlist settings and with all
controls at both ends of their travel, and holds eight of them (Distortion +,
Big Muff, Rat, JCM800 preamp, 5E3, the Klon Centaur, the MOSFET overdrive
and the treble booster) to committed ngspice output.

## Differences from LiveSPICE

The reference here is ngspice, so where LiveSPICE and SPICE disagree, or
where LiveSPICE's equations do not hold up, the netlists follow SPICE:

* **Diodes, transistors, JFETs** use SPICE's equations at 27 °C. LiveSPICE
  uses `VT = 25.35 mV`, an injection-form Ebers-Moll transistor, and a JFET
  whose linear region reads `|Vds| (2 (Vgs - Vt0) - 1)`.
* **Op-amp output resistance** is positive; LiveSPICE's stamp gives it the
  opposite sign.
* **Ideal op-amps** become a controlled source with a gain of one million.
  They have no supply rails, in LiveSPICE as here, so they never clip.
* **Pentodes** follow Koren's published formula. LiveSPICE's puts the plate
  voltage where Koren has the screen voltage and drops a factor of two. The
  5E3 schematic carries `Ex = 1.5` tuned for that variant, so its 6V6s idle
  hotter here than in LiveSPICE.
* **Centre-tapped transformers** conserve power; LiveSPICE's equations make
  the primary carry twice the current the secondaries deliver.
* **Inductors** get one micro-ohm of resistance at DC (in the solver and in
  the deck given to ngspice). Without it the 5E3's output transformer has no
  defined operating point, and ngspice starts from a wrong one.
* **Switches** are frozen in the position saved in the schematic.

## Known limits of these netlists

* **MXR Phase 90** as converted does not sweep; see the next section.
* **Zener diodes** (one, in the Phase 90) are plain diodes, as in LiveSPICE.
* Not converted: `Wien Bridge Oscillator` and `Op-Amp Model`
  (expression-driven sources; only a sine, `0.5*Sin[251.327*t] V`, converts,
  which is what `Floating Input` and `Floating Voltage Source` carry), and
  the five `Subcircuit *` schematics (references to other files).

## The Phase 90 and its oscillator

`mxr-phase-90.cir` is the faithful conversion, and it is a fixed phase
shifter. In the LiveSPICE schematic the sweep oscillator's op-amp is ideal
(no rails, so the Schmitt trigger around it cannot switch) and a 10 mF
capacitor sits between its output and its input. Worked out by hand from the
converted netlist, that loop has no oscillating mode: it settles. That is a
reading of the schematic, not an observation of LiveSPICE running it.

`mxr-phase-90-sweeping.cir` is the same circuit with the stock relaxation
oscillator put back, written by hand:

* the oscillator's op-amp has supply rails (the macro-model the other
  netlists use), with its gain-bandwidth lowered to 20 kHz. A trigger that
  flips within one sample has no continuous path for a fixed-step solver to
  follow, and at the original 1 MHz Newton fails on every switch; the sweep
  is a few hertz at most, so the slower op-amp changes nothing audible;
* the 15 uF capacitor charges through the `Speed` control (about 0.15 Hz to
  3 Hz, 0.8 Hz at the netlist position);
* the bias is a 5.1 V source, since the diode model has no zener breakdown;
* `Trimmer` sets where the sweep sits on the JFETs' pinch-off, as the trim
  pot does on the pedal. It is touchy, as on the pedal: at 0.50 the JFETs
  are cut off for part of the cycle, at 0.62 the sweep is shallow.

The oscillator starts by itself from the operating point.

## The Klon Centaur

LiveSPICE has no schematic of it. `klon-centaur.cir` is written by hand from
the schematic drawn by ElectroSmash, as reproduced in J. Chowdhury's paper
on modelling this pedal ("A Comparison of Virtual Analog Modelling
Techniques for Desktop and Embedded Implementations", 2020), and its gain
stage was checked value by value against the LTspice file of that paper.
That schematic is a tracing of the pedal by others. No pedal was measured
here, so what follows says the netlist does what the schematic says, not
that it sounds like one.

`Gain` is the pedal's dual potentiometer, as one ganged control (`gang=`):
one half sets the gain of the clipping stage, the other takes the clean
signal away as the gain rises. Small signal, `Output` at full, from ngspice
on the flattened deck:

* everything rests at 4.5 V, and the output at 0 V;
* with `Gain` at 0 the clipping stage is silent (-25 dB at 800 Hz) and the
  pedal is a flat boost of 13 to 15 dB from 50 Hz to 3 kHz;
* with `Gain` at 1 the clean path is out (-25 dB at 800 Hz, and falling
  below) and the gain is a hump of 48 dB at 800 Hz, 26 dB at 50 Hz;
* in between, the two cross over: 24, 27 and 31 dB at 800 Hz for 0.25, 0.5
  and 0.75;
* `Treble` is a shelf centred near 1 kHz, from -7.4 dB to +16.9 dB at
  12.8 kHz, 2.8 dB at the netlist position.

What is not the pedal:

* **The supply.** The pedal makes 16.2 V and -8.6 V from 9 V with a charge
  pump, and 4.5 V with a divider. Here the four are ideal sources.
* **The diodes.** They are the 1N34A model of the Distortion +, LiveSPICE's.
  The pedal's are a germanium type its maker has not named, and they are
  much of what it is known for: this is where the netlist is furthest from
  one.
* **The op-amps** are the macro-model of the converted netlists with a
  TL072's figures (3 MHz, 200 V/mV). With `Gain` up, the one in the
  clipping stage runs into its 9 V supply; how it does so is the
  macro-model's.
* **The footswitch** is frozen with the effect on. The bypass path is kept,
  because the schematic keeps it connected: it loads the buffer and reaches
  the output through 68 kOhm, which by the resistances puts the buffer's
  signal there about 29 dB down at the netlist `Output`.

Against ngspice at full `Gain` the error is -34.0 dB at 48 kHz and -63.3 dB
at 192 kHz (0.5 V peak in): an op-amp that clips against its rails wants
oversampling, as the Distortion + does.

## The Distortion + on a real supply

`mxr-distortion-plus.cir`, like the LiveSPICE schematic, feeds its op-amp
from an ideal 9 V and an ideal 4.5 V. `mxr-distortion-plus-powered.cir` is
the same signal path, written by hand, on a supply that can move: 9 V behind
10 ohm with 100 uF at the pedal, and the bias taken from that supply by two
1 Mohm resistors and 1 uF.

That needed a different op-amp. LiveSPICE's macro-model clamps its gain stage
straight onto the rails and takes its output current from ground, so on a
supply with any resistance its clamp current (an artefact, amperes of it)
would shake the rail, while the current it really delivers would not.
`opamp_powered` clamps against buffered copies of the rails and draws its
output current from its supply pins, plus the 1.7 mA a 741 takes at rest.

Measured with a DI guitar at full Drive: the supply moves by 2 mV, the bias
by less than a millivolt, and the output differs from the ideal-supply
netlist by -55 dB. On a healthy supply this pedal does not sag: it draws a
couple of milliamps whatever it plays. The netlist is there as the pattern
for circuits where the supply does matter, and for starving it on purpose
(raise `Rsupply`). It costs 2.4 times the ideal version, for two more
nonlinear ports.

## A delay and a reverb

No LiveSPICE schematic is a delay or a reverb, for a reason: their heart is
not a circuit a simulator can draw. It is a bucket-brigade chip clocked a
thousand times a millisecond, a tape, a spring, a plate. The delay element
(`A` in the netlist) stands for that heart, as an ideal line that reads a
voltage and gives it back later. Both netlists are written by hand around it.

`robine-analog-delay.cir` is the architecture bucket-brigade delays share,
not a particular pedal: a second-order low-pass before the line and one
after it, so that each repeat is darker than the last; a diode limiter on
what comes back, so that repeats pushed past unity saturate and
self-oscillate instead of growing without end; `Time` from 30 to 600 ms,
gliding when turned. Measured on an impulse at the netlist settings: repeats
181 ms apart, each 8 dB under the one before; with `Repeat` at full they
hold their level and build up to the limiter. Not modelled: the chip's clock
noise and aliasing, and the compander.

`robine-plate-reverb.cir` is J. Dattorro's plate reverberator ("Effect
Design, Part 1", JAES 1997) written as a netlist: four allpass diffusers, a
ring of four allpasses and four delay lines with his lengths and
coefficients, his seven left-channel output taps. Nothing is modulated and
it is mono. `Decay` and `Damping` are ganged controls (`gang=`), each moving
several potentiometers. Measured reverberation time at the netlist damping:
1.1 s with `Decay` at 0.3, 1.7 s at 0.5, 3.2 s at 0.7, about 9 s at 0.9.

Both are compared with ngspice in the table above, the line being given to it
as a matched transmission line between two buffers. The reverb's 192 kHz run
does not finish within the survey's time limit. Neither has been listened
to by the author of the netlists; the measurements say they do what the
design says, not that they sound good.

## A tremolo and a chorus

Two effects that need something to wobble, written by hand. Their
oscillators are sources (`SIN` in the netlist), not circuits: where the
Phase 90 above builds its own from an op-amp and a capacitor, these take
theirs ready made, with its frequency as a control.

`robine-tremolo.cir` is a JFET used as a resistor to ground. The oscillator
swings its gate just around pinch-off, from open circuit to about 1 kOhm,
and the level follows from 1 down to 0.28 (11 dB), faster near the top than
near the bottom, as such tremolos do. `Speed` runs from 1 to 12 Hz, and
`Depth` takes the gate from the oscillator to a voltage that keeps the JFET
off. A JFET is only a resistor for a few millivolts this close to
pinch-off, so the signal is taken down by a hundred before it and back up
after. Being plain SPICE, it is compared with ngspice like the others.

`robine-chorus.cir` is the architecture bucket-brigade choruses share, with
the ideal delay line where the chip would be. What makes it a chorus is
`sweep=` on the line: the voltage of a node moves the delay within its
range, one volt for the whole of it, and here that node is the oscillator
behind the `Depth` control. `Delay` is the time the sweep moves around (2.5
to 10 ms), `Rate` the oscillator (0.1 to 8 Hz), `Mix` goes from dry to wet,
which alone is a vibrato. As in the delay, a low-pass sits either side of
the line; the chip's clock noise and its compander are not modelled.

## A MOSFET overdrive and a treble booster

Two netlists written by hand for what the device models gained after the
conversions were made, each held to ngspice by `cargo test`.

`robine-mosfet-overdrive.cir` puts the two uses pedals make of a small
MOSFET one after the other. A common-source booster, biased from its own
drain, whose `Gain` shorts its source resistance (0 to 30 dB); then two
MOSFETs with their gates tied to their drains, back to back in series, so
that one's channel is in line with the other's body diode in both
directions. The signal is held within about 2.4 V either side, with the
soft knee of a square law. The model is a BS170 reduced to what level 1
simulates here: threshold, transconductance, body diode.

`robine-treble-booster.cir` is a one-transistor germanium booster on a
positive ground, in the manner of those of the 1960s. It is there for what
a transistor's model adds to such a stage: the collector-base capacitance,
which the gain of the stage multiplies into a couple of nanofarads at the
base (the Miller effect), against a 5 nF input capacitor; the charge the
transistor stores when it conducts; its Early voltage. The values are in
the range of an OC44 and are not measurements of one. Against ngspice its
error falls by 12 dB per octave of sample rate like any other circuit's,
which is the check that the stored charges are integrated correctly: -42.8,
-55.0, -67.2 and -79.4 dB at 48, 96, 192 and 384 kHz for 0.3 V in.

## An ambient board

Three netlists written for ambient guitar, the three things the rest of the
library lacked for it. They are not models of particular pedals. The survey
table above was not re-run for them; the figures here were measured with
`spice-lab render` on plucked-string test signals.

`robine-swell.cir` is the auto-swell every slow-gear pedal shares: it takes the
pick off each note and lets it bloom. A fast and a slow envelope follow the
signal; while the fast one leads, a transistor empties a capacitor, and when
the note has settled the capacitor charges through `Attack` and closes a JFET
used as a resistor to ground. The attack is taken down by about 41 dB, the
swell starts about 0.5 s after the onset and is back at 0 dB after 1.2 to
1.5 s, and at rest the signal passes untouched. It is plain SPICE, so it is
compared with ngspice: -46.8, -53.8, -68.6 and -82.1 dB at 48, 96, 192 and
384 kHz for 0.3 V in, no unconverged sample.

`robine-tape-echo.cir` is a tape echo: record filters, a diode pair that
saturates what is recorded, an ideal delay line, a darker play filter, and
wow and flutter that move the delay time through the line's `sweep` input.
`Time` goes from 60 ms to 1.2 s; repeats at 147 ms for `Time` at 0.3, each
3.7 dB below the one before at `Repeat` 0.6. At `Repeat` 1 the loop gain is
1.1 and the repeats settle on the limiter at about 1.6 V instead of growing.
At full `Age` the pitch moves about -3.0 and +3.3 percent. A circuit with a
swept delay line cannot be written for ngspice, so it is not compared; the
figures above are measurements of the simulation, not proofs.

`robine-ambient-reverb.cir` is `robine-plate-reverb.cir` with what ambient
asks of it: a predelay up to 250 ms, a `Size` knob ganged over every delay
of the network, a loop gain that lets the tail run for tens of seconds, a
low-cut in the ring, and two slow oscillators moving two of the tank delays
(`Mod`) so that the tail does not ring. With `Mod` at 0 its impulse response
correlates at 0.966 with the plate reverb's. T60 is 1.2, 1.8, 3.0 and 9.6 s
for `Decay` at 0.3, 0.5, 0.7 and 0.9, and stays stable at 1. The roughness of
the tail's spectrum falls from 9.5 dB (`Mod` 0) to 6.7 dB (`Mod` 0.4). Like
the echo it has swept delays and is not compared with ngspice. It runs about
63 times faster than real time.

Not done: a shimmer (it needs a pitch shifter, which this dialect has no
element for), a freeze, a spring reverb.
