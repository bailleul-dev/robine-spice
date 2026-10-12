# Measurements — Apple M1, 2026-10-12

Release builds, one core, laptop under light background load. Regenerate with `make bench` and `make compare`.

## Throughput

`spice-lab bench`: 5 s of a three-partial test signal per measurement, 5 measurements, blocks of 64.

* `ns/sample`: mean CPU time per sample; `best` is the fastest of the 5 measurements.
* `RTF`: seconds of audio processed per CPU second.
* `iterations/sample`: Newton iterations; `unconverged`: samples that hit the 50-iteration cap.
* `set_control`: cost of moving one potentiometer.

### MXR Distortion + (1 V peak in)

| rate Hz | ns/sample | best | RTF | CPU % | iterations/sample | unconverged | set_control µs |
|--------:|----------:|-----:|----:|------:|------------------:|------------:|---------------:|
| 48000 | 335 | 334 | 62 | 1.61 | 3.39 | 0 | 0.28 |
| 96000 | 313 | 313 | 33 | 3.00 | 3.06 | 0 | 0.28 |
| 192000 | 292 | 291 | 18 | 5.60 | 2.83 | 0 | 0.27 |

### Big Muff Pi (0.3 V peak in)

| rate Hz | ns/sample | best | RTF | CPU % | iterations/sample | unconverged | set_control µs |
|--------:|----------:|-----:|----:|------:|------------------:|------------:|---------------:|
| 48000 | 1836 | 1832 | 11 | 8.81 | 3.36 | 0 | 1.60 |
| 96000 | 1696 | 1692 | 6 | 16.29 | 3.06 | 0 | 1.59 |
| 192000 | 1461 | 1447 | 4 | 28.05 | 2.78 | 0 | 1.59 |

## Against ngspice

`spice-lab compare`: same flattened deck and same samples for both, ngspice 46 with a time step at least 8 times finer. `error dB` is the RMS difference relative to the AC part of the output. `ngspice reltol` is the tightest tolerance ngspice completed with.

### MXR Distortion + (0.05 s, 1 V peak)

| rate Hz | max error V | error dB | output RMS V | iterations/sample | unconverged | ngspice reltol |
|--------:|------------:|---------:|-------------:|------------------:|------------:|---------------:|
| 48000 | 4.517e-3 | -51.2 | 0.1582 | 3.39 | 0 | 1e-7 |
| 96000 | 9.707e-4 | -62.1 | 0.1582 | 3.05 | 0 | 1e-7 |
| 192000 | 3.118e-4 | -73.9 | 0.1582 | 2.83 | 0 | 1e-7 |
| 384000 | 7.598e-5 | -86.1 | 0.1582 | 2.64 | 0 | 1e-7 |

### Big Muff Pi (0.05 s, 0.2 V peak)

| rate Hz | max error V | error dB | output RMS V | iterations/sample | unconverged | ngspice reltol |
|--------:|------------:|---------:|-------------:|------------------:|------------:|---------------:|
| 48000 | 2.532e-2 | -42.6 | 0.1713 | 3.32 | 0 | 1e-5 |
| 96000 | 1.096e-2 | -52.9 | 0.1713 | 3.03 | 0 | 1e-5 |
| 192000 | 2.958e-3 | -64.9 | 0.1713 | 2.76 | 0 | 1e-4 |
| 384000 | 1.022e-3 | -76.7 | 0.1713 | 2.41 | 0 | 1e-4 |
