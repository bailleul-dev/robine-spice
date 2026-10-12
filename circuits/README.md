# Circuits

Netlists in the dialect documented in the `robine-spice` crate.

| file | source |
|------|--------|
| `mxr-distortion-plus.cir` | LiveSPICE `Tests/Examples/MXR Distortion +.schx` |
| `big-muff-pi.cir` | LiveSPICE `Tests/Examples/Big Muff Pi.schx` |

Both were produced by `spice-lab convert` (`make convert`) from the example
schematics of [LiveSPICE](https://github.com/dsharlet/LiveSPICE) at commit
`b2a4bb0`. LiveSPICE is MIT licensed, copyright (c) 2013 Dillon Sharlet; the
component values and the op-amp macro-model are its work.

Two deliberate differences from what LiveSPICE simulates:

* transistors and diodes use SPICE's equations at 27 °C (the reference here
  is ngspice), where LiveSPICE uses its own Ebers-Moll form and
  `VT = 25.35 mV`;
* the op-amp's output resistance is positive; LiveSPICE's stamp gives it the
  opposite sign.
