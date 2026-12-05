# Hardware — a robine-spice amp head (draft)

Status: **design notes, nothing built or measured yet.** This file records
the choices made so far for running robine-spice in a dedicated amp head,
why they were made, and what is still open. Figures marked *to verify* come
from datasheets or third-party pages that have not been checked against
hardware.

The goal: a head that runs a robine-spice netlist (an AC30, a Big Muff, a
Fuzz Face…) on its own, with an analog guitar input that loads the pickup
like the real first device would, a low-latency codec, and a power stage
whose interaction with the real speaker the solver can see.

## Why not buy one

The commercial amps looked at (Boss Katana Gen 3, Vox Cambridge50/MV50,
Quilter, Wampler Pedalhead, Line 6 Catalyst, NUX, Valeton) either model a
generic character rather than a circuit, or do not say how their power
stage meets the speaker. One public measurement of a Katana Artist's power
stage, fed through Power Amp In into a reactive load, came out flat: no sign
of the speaker's impedance in the response. Quilter (current feedback) and
the Wampler Pedalhead (measures voltage and current at the speaker and
adapts) are the ones that do treat the speaker as part of the amp.

## Architecture

Two boards on one compute board, one clock for everything audio.

```
                         ┌──────────────────────────────────────────────┐
                         │  Compute: Orange Pi 6 Plus (CIX P1)           │
                         │  2 Cortex-A720 cores isolated for audio,      │
                         │  rest for Linux, UI, MIDI, updates            │
                         │  robine-spice solver, NEON / SVE2             │
                         └──────────────▲──────────────┬────────────────┘
                                        │ I2S/TDM       │ I2C (codec setup,
                                        │ (40-pin hdr)  │  load switches)
┌───────────────────────────────────────┴──────────────▼────────────────┐
│  Board 1 — Audio HAT (40-pin header)                                  │
│                                                                       │
│  GUITAR IN ──► input protection ──► switchable pickup load ──► JFET   │
│  (6.35 mm)                          (1 MΩ / ~10 kΩ / + cable C)  buffer│
│                                                                 │     │
│                                                                 ▼     │
│                                              ┌──────────────────────┐ │
│  SENSE IN (I, V) ◄── differential pair ──────┤ ADC1 guitar          │ │
│  from board 2                                │ ADC2 speaker current │ │
│                                              │ ADC3 speaker voltage │ │
│                                              │ ADC4 spare / aux     │ │
│  LINE/PHONES OUT ◄── output driver ◄─────────┤ DAC1-2 line/phones   │ │
│  TO POWER AMP    ◄── differential driver ◄───┤ DAC3 power amp drive │ │
│                                              │  4-in/4-out codec,   │ │
│                                              │  one clock (AK4619?) │ │
│                                              └──────────────────────┘ │
└──────────────────────────────▲───────────────────────┬────────────────┘
                     I, V sense │ (differential, star   │ drive signal
                                │  ground, shielded)    ▼ (differential)
┌───────────────────────────────┴───────────────────────────────────────┐
│  Board 2 — Power amp (separate, 24–48 V)                              │
│                                                                       │
│   class D amp ──►── R_shunt ──►── SPEAKER OUT ──► open-back cabinet    │
│   (TPA32xx-class)    │                │                                │
│                      ▼                ▼                                │
│                 current sense    voltage sense                         │
│                 amp, PWM-        (differential                         │
│                 tolerant         divider + RC)                         │
│                 (INA240-class)                                         │
│   PSU 24–48 V ── also feeds board 1 through its own regulators         │
└───────────────────────────────────────────────────────────────────────┘
```

Why two boards: the class D stage runs at tens of volts, switches at
hundreds of kHz and heats up; the guitar input is a 1 MΩ node a few
millivolts strong. They share a star ground and nothing else but the
differential sense and drive lines.

Why one codec for guitar, current and voltage: the solver must see the
speaker's current on the same sample clock as the guitar. Two converters
with two clocks drift apart, and any loop that uses the measurement would
see a varying delay — artefacts or instability.

## Compute: Orange Pi 6 Plus

Chosen over the alternatives because the solver is bound by single-core
speed, and the CIX P1's Cortex-A720 cores are the fastest ARM cores found
on a board that can go in a box (reported at roughly Apple M1 level, *to
verify* with `spice-lab bench` once a board is here; the M1 is the machine
BENCH.md was measured on).

| board | SoC / big cores | ISA | onboard audio | notes |
|---|---|---|---|---|
| **Orange Pi 6 Plus** | CIX P1, A720 | ARMv9, NEON + SVE2 (128-bit) | 3.5 mm in/out, codec unnamed | chosen; smallest CIX P1 board |
| Radxa Orion O6 / O6N | CIX P1, A720 | ARMv9 | O6: codec, 2×I2S on the 40-pin header | mini-ITX, larger, dearer; I2S not in mainline Linux yet |
| Orange Pi 5 Plus / Rock 5B / BPI-M7 | RK3588, A76 | ARMv8, NEON | ES8388 / ES8316 on I2S, mainline | mature, slower; fallback for prototyping |
| Raspberry Pi 5 | BCM2712, A76 | ARMv8, NEON | none | I2S goes through the RP1 chip; Elk Audio OS has no low-latency driver for it |
| Bela Gem (PocketBeagle 2) | A53 1.4 GHz | ARMv8 | <1 ms round trip, 24-bit/96 kHz | proves the latency target; far too slow for the solver |
| Daisy Seed / Seed2 DFM | STM32H7 (M7) | — | ~0.5 ms measured loopback | same: latency yes, compute no |

Notes:

* Twelve cores are more than needed; the spare ones keep the system away
  from the two isolated audio cores (`isolcpus`, `nohz_full`, SCHED_FIFO).
* SVE2 on the A720 is still 128 bits wide. It brings predication and richer
  instructions, not wider vectors. Code that runs on the M1 runs here as is.
* Drivers (device tree for the HAT, codec driver, any I2S fixes on CIX) are
  to be written; that is accepted.
* An x86 board (Ryzen Embedded, AVX-512) would be faster per instruction
  but has no I2S: audio would go through USB or PCIe again.

## Board 1 — audio HAT

### Guitar input

The head is always the first thing the guitar sees when a pedal is
emulated in the netlist, so the input must present that pedal's load to the
pickup — physically, before conversion. A fixed 1 MΩ is right for amps and
for buffered pedals (the Klon's input is an op-amp buffer); it is wrong for
a germanium fuzz (Fuzz Face, germanium Big Muff), whose low input impedance
is what makes it darken and clean up with the guitar's volume knob.

Draft of the input stage (values are starting points, not a design):

```
GUITAR TIP ──┬── R1 1k ──┬─────────────────┬──────────────┬──────────► to buffer (+)
             │           │                 │              │
            TVS        C1 100p           R_hi 1M        SW1 ──┐       SW2 ──┐
         (low leak)   (RF)                 │              │   │         │   │
             │           │                 │            R_lo  │       C_cab │
GND ─────────┴───────────┴─────────────────┴──────────  ~10k ─┘      470p–1n┘
                                                          │              │
                                                         GND            GND
SW1 on  → fuzz load (~10 kΩ, set per netlist)
SW2 on  → adds cable capacitance
both off → 1 MΩ (amps, buffered pedals)
```

* Switches: analog switches (or small signal relays) driven over I2C/GPIO
  by the software from the netlist's first stage. At a 1 MΩ node their
  leakage, capacitance and charge injection matter: choose low-leakage
  parts, or relays, and mute while switching. *To verify* on the bench:
  the noise floor with the switches off.
* Buffer: JFET-input op-amp (OPA1641-class), unity gain, then a gain stage
  sized for the codec's full scale and a differential ADC driver.
* Supply: the buffer wants headroom for hot pickups (a few volts peak).
  Either a split rail from a small isolated/charge-pump supply, or a
  single rail with a clean mid-supply reference. Open.
* Later, maybe: measure the pickup itself (a sweep at start, or a pilot
  tone) to model it in the netlist. Not in the first revision.

### Codec

Needs at least three synchronous inputs (guitar, speaker current, speaker
voltage) and two to three outputs (power-amp drive, line/phones), one
clock, I2S/TDM, and a low-latency digital filter. A 2-in/2-out codec
(PCM3060, CS4272, the ADAU1961 of the Pisound Micro) is not enough.

* Candidate: **AKM AK4619** (4 ADC / 4 DAC, TDM). *To verify:* group delay
  of its filters, availability.
* Run at 96 kHz: it halves the converters' filter delay compared with
  48 kHz, and robine-spice's error against ngspice falls with the rate
  (circuits/README.md).

### Existing HATs, for reference

| HAT | input | input impedance | fit |
|---|---|---|---|
| Elk Pi (Elk Audio, legacy, Pi 3B+) | 2 guitar/bass inputs, +10 dB | **1 MΩ** (others 122 kΩ) | the only one with a true instrument input; second hand at best |
| Pisound (Blokas) | 6.35 mm stereo, 0–40 dB gain | 100 kΩ ‖ 2 pF | loads the pickup; needs a buffer in front |
| Pisound Micro (Blokas) | pin headers, ADAU1961 | line level | a module to design around, not plug-and-play |
| HiFiBerry DAC+ ADC Pro, Waveshare WM8960… | line / mic | — | not for guitar |

None does the switchable pickup load, nor three synchronous inputs; hence
designing board 1.

## Board 2 — power amp and speaker sense

* Class D, 24–48 V, TPA32xx-class (or MA12070-class); bridged output.
* Shunt (tens of mΩ) in series with the speaker, read by a current-sense
  amplifier built to reject PWM common mode (INA240-class), sent
  differentially to board 1.
* Speaker voltage read across the terminals through a differential divider
  and an RC filter that removes the switching residue.
* Its own supply; board 1 gets regulated rails from it through filtering.

### How the solver uses the speaker — open question

Voltage and current at the speaker give its impedance, live, with the real
open-back cabinet. Two ways to use it:

1. **Identify, then simulate.** Fit a speaker model (resonance, Q,
   voice-coil R and L) from I and V, at start-up and slowly while playing,
   and put that model in the netlist as the output transformer's load. The
   tube–speaker interaction is then computed inside one sample, with no
   loop through the converters. This is what the Wampler Pedalhead's
   "learn" does, in spirit.
2. **Close the loop through the measurement.** Feed the measured current
   back into the solver every sample. The loop then contains the
   converters' and the buffer's delay (around a millisecond): it would only
   be stable well below the frequencies where the speaker's impedance
   matters most. Probably not viable as is.

Option 1 first. An analog alternative, if the digital one falls short: a
power stage with current feedback and adjustable output impedance
(Quilter's approach), the solver modelling only up to the phase inverter.

## Latency budget (target ≤ 1.5 ms round trip, estimate)

| stage | at 96 kHz |
|---|---|
| ADC digital filter | ~0.25 ms (*to verify* for the chosen codec) |
| input buffer, 16 samples | 0.17 ms |
| solver | must finish within the buffer period |
| output buffer, 16 samples | 0.17 ms |
| DAC digital filter | ~0.25 ms (*to verify*) |
| **total** | **≈ 0.85 ms + margin** |

Needs a real-time kernel (PREEMPT_RT, or Xenomai as in Elk Audio OS) and
the isolated cores. USB interfaces, for comparison, sit around 3–4 ms
round trip at best.

## Software work this implies

* Device tree and ALSA driver for board 1 on the CIX P1 (I2S/TDM, codec,
  load switches, sense channels).
* A runner: TDM in → robine-spice → TDM out, on isolated cores, fixed
  small blocks.
* A way for a netlist to declare its input load (so the head sets SW1/SW2)
  and to take the speaker as a part fed by measurement.
* Performance: the AC30 netlist (`circuits/vox-ac30-top-boost.cir`, four
  cathode-biased EL84 without feedback) does not hold real time on the M1
  today; profile it before relying on the CIX P1. An AVX-512 path is also
  worth having for x86.

## Next steps

1. Buy an Orange Pi 6 Plus; run `spice-lab bench` on the shipped circuits;
   compare with BENCH.md (M1).
2. Prototype I2S with the board's own codec or a Pisound to get the
   real-time chain and its latency measured, before any custom board.
3. Pick the codec from datasheets (inputs, TDM, filter delay, stock).
4. Draw board 1 (KiCad), have 5–10 made and assembled (JLCPCB/PCBWay; a few
   tens of euros a board, *estimate*).
5. Board 2 and the speaker identification after board 1 works.
