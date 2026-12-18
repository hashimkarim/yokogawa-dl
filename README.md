# yokogawa-dl

Remote control of Yokogawa DL-series oscilloscopes over RS-232, from Rust, C,
Python or the command line. One Rust core does all the protocol work; the C
and Python layers are thin bindings over it, so a fix lands in all three.

Tested on a **DL1640** (model 701630, firmware F1.12). Other DL models that use
the same command set should work, but their waveform scaling must be checked
(see "Scaling" below).

| Layer | Path | Output |
|---|---|---|
| Rust library | `crates/yokogawa-dl` | crate `yokogawa_dl` |
| CLI | `crates/dl-cli` | binary `dl` |
| C API | `crates/yokogawa-dl-c` | `libyokogawa_dl.so` / `.a`, header in `include/` |
| Python | `python` | wheel `yokogawa_dl` (PyO3, abi3, Python ≥ 3.9) |

## Hookup

- Scope: `MISC > Remote Cntl`: Device **RS232**, **57600**, **8-NO-1**, Rx-Tx **NO-NO**, Terminator **LF**.
  These are the library defaults. The terminator must be LF: a trailing CR
  reaches the scope as an extra parameter (error 108).
- PC: any USB-RS232 adapter plus a **null-modem** adapter in front of the
  scope. Both ends are DTE, so a straight cable connects transmit to transmit.
- If nothing answers, bridge pins 2 and 3 of the adapter: anything sent should
  come straight back. That separates a PC-side fault from a scope-side one.

## Behaviour worth knowing

- Opening a connection sets `:COMMunicate:HEADer OFF;VERBose OFF` so replies
  are bare values. Those settings only change the reply format.
- A running DL1640 sends an **empty record**. `capture()` stops the scope if it
  is running, reads, then restarts it; `waveform()` alone expects it stopped.
- Waveform reads change only the `:WAVeform` transfer settings (trace, WORD
  format, LSB-first, start/end).
- A rejected command also pops an error box on the scope's screen; ESC clears
  it. The library reads the error queue after each setting and raises it.
- At 57600 baud a 2004-point record takes about 1.3 s including the setup
  queries. Long records scale with their size (about 2 bytes per point).

## Scaling

`volts = range × raw / 3072 + offset`, from `:WAVeform:RANGe?` and
`:WAVeform:OFFSet?`. On the DL1640 one ADC step is 128 raw counts and a
division is 24 steps. This was checked against the scope's own MAX/MIN/RMS of
the same stopped record, and the hardware test below re-checks it.

## Use

```sh
cargo build --release
target/release/dl idn
target/release/dl measure 1 pp rms freq
target/release/dl wave 1 -o ch1.csv          # time_s,volts
target/release/dl query ":TIMebase:TDIV?"
target/release/dl write ":TIMebase:TDIV 2us" # reports the scope's error, if any
```

`--port` / `DL_PORT` and `--baud` / `DL_BAUD` select the link (default
`/dev/ttyUSB0`, 57600).

```rust
let mut scope = yokogawa_dl::Scope::open_serial("/dev/ttyUSB0", 57600)?;
let wave = scope.capture(1)?;
println!("{} V p-p", wave.peak_to_peak());
```

### C

```sh
cargo build --release -p yokogawa-dl-c
cc -Icrates/yokogawa-dl-c/include crates/yokogawa-dl-c/examples/capture.c \
   target/release/libyokogawa_dl.a -lpthread -ldl -lm -o capture
./capture /dev/ttyUSB0
```

Functions return 0 or a negative `DL_ERR_*` code; `dl_last_error()` describes
the failure. See `include/yokogawa_dl.h`.

### Python

```sh
cd python && maturin build --release      # or: uvx maturin build --release
pip install target/wheels/yokogawa_dl-*.whl
```

```python
import yokogawa_dl as dl
with dl.Scope("/dev/ttyUSB0") as scope:
    print(scope.identify(), scope.measure(1, "pp"))
    wave = scope.capture(1)          # .volts, .times(), .dt, .t0, .to_csv()
```

Errors: `TimeoutError` (no reply), `dl.ScopeError` (scope rejected a command),
`dl.DlError` (everything else).

## Tests

```sh
cargo test --workspace                                   # no hardware needed
DL_PORT=/dev/ttyUSB0 cargo test -p yokogawa-dl -- --ignored --test-threads=1
DL_PORT=/dev/ttyUSB0 pytest python/tests                 # after installing the wheel
```

The hardware tests need a trace on CH1 and leave the run state as they found
it. The Python suite sends one bad command on purpose, so clear the error box
on the scope with ESC afterwards.
