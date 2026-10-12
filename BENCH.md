# Measurements — Apple M1, 2026-10-12

Release builds, one core, laptop under light background load. Regenerate with `make spice-bench` and `make spice-compare` in robine-wavelab. These are the two circuits the project started with; the table for all 47 is in [`circuits/README.md`](circuits/README.md).

## Throughput

`spice-lab bench`: 5 s of a three-partial test signal per measurement, 5 measurements, blocks of 64.

* `ns/sample`: mean CPU time per sample; `best` is the fastest of the 5 measurements.
* `RTF`: seconds of audio processed per CPU second.
* `iterations/sample`: Newton iterations; `unconverged`: samples that hit the 50-iteration cap.
* `set_control`: cost of moving one potentiometer.

### MXR Distortion + (1 V peak in)

| rate Hz | ns/sample | best | RTF | CPU % | iterations/sample | unconverged | set_control µs |
|--------:|----------:|-----:|----:|------:|------------------:|------------:|---------------:|
| 48000 | 359 | 351 | 58 | 1.72 | 3.39 | 0 | 0.27 |
| 96000 | 328 | 326 | 32 | 3.15 | 3.06 | 0 | 0.27 |
| 192000 | 307 | 303 | 17 | 5.89 | 2.83 | 0 | 0.27 |

### Big Muff Pi (0.3 V peak in)

| rate Hz | ns/sample | best | RTF | CPU % | iterations/sample | unconverged | set_control µs |
|--------:|----------:|-----:|----:|------:|------------------:|------------:|---------------:|
| 48000 | 1953 | 1935 | 11 | 9.37 | 3.36 | 0 | 1.27 |
| 96000 | 1800 | 1798 | 6 | 17.28 | 3.06 | 0 | 1.27 |
| 192000 | 1566 | 1561 | 3 | 30.06 | 2.78 | 0 | 1.28 |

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
