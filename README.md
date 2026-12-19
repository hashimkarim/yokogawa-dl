# yokogawa-dl

Remote control of Yokogawa DL-series oscilloscopes over RS-232, from Rust, C,
Python or the command line. One Rust core does all the protocol work; the C
and Python layers are thin bindings over it, so a fix lands in all three.

Tested on a **DL1640** (model 701630, firmware F1.12). Other DL models that use
the same command set should work, but their waveform scaling must be checked
(see "Scaling" below).

This is the scope driver only. For probe maps from a KiCad design, a 3D view of
where each probe goes, and a journal of captures, see
benchmate (a separate project), which is built on it.

| Layer | Path | Output |
|---|---|---|
| Rust library | `crates/yokogawa-dl` | crate `yokogawa_dl` |
| CLI | `crates/dl-cli` | binary `dl` |
| C API | `crates/yokogawa-dl-c` | `libyokogawa_dl.so` / `.a`, header in `include/` |
| Python | `python` | wheel `yokogawa_dl` (PyO3, abi3, Python ≥ 3.9) |
| MCP server | `crates/dl-mcp` | binary `dl-mcp` (stdio) |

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
- A settings change clears the record. A capture straight after one re-runs
  the scope until a record exists (up to the reply timeout).
- For a fresh record tied to a trigger, use `single(wait)` (`:SSTart?`) and
  then `capture()`. It leaves the trigger mode at SINGLE; set it back if needed.
- `screenshot()` returns the screen as a colour PNG (640×480, about 5 s). It
  stops a running scope for the capture, like waveform reads, and puts the
  front panel's IMAGE SAVE format and tone back.
- `setup()` saves the front-panel setup (`*LRN?`, ACQuire, CHANnel, TIMebase
  and TRIGger groups) and `restore_setup()` replays it group by group (about
  13 s), returning any group the scope refused. F1.12 writes the simple
  trigger source as `:TRIG:SOUR`, which it then rejects; the library rewrites
  it to `:TRIG:SIMP:SOUR`, and replays each channel's probe before its V/div
  (a probe change rescales V/div). The acquisition counts only accept writes
  while stopped, so restore runs stopped and puts the run state back. It
  covers only those four groups: measurements, zoom and math are not saved.
- Writing the trigger mode (`set_trigger_mode`, `:TRIGger:MODE`) starts
  acquisition, even when the mode is unchanged.
- Waveform reads change only the `:WAVeform` transfer settings (trace, WORD
  format, LSB-first, start/end).
- After a reply times out, the library gets back in step before the next
  command: it asks a numbered question and throws away everything up to that
  answer, so a late reply is never taken for the next one. Until the scope
  answers, every call fails with a timeout.
- A rejected command also pops an error box on the scope's screen; ESC clears
  it. The library reads the error queue after each setting and raises it.
- Command syntax follows the DL1600 communication manual (IM 701610-17E).
  A local Markdown copy can live in `docs/manual/` (gitignored: Yokogawa's copyright).
- At 57600 baud a 2004-point record takes about 1.3 s including the setup
  queries. Long records scale with their size (about 2 bytes per point).

## Faster captures

By default a capture downloads the whole record at full resolution. These
options trade something for speed; times are for a 10,020-point record at
57600 baud on the DL1640.

| Option | Time | What you give up |
|---|---|---|
| whole record (default) | 3.5 s | nothing |
| `--fast`: one byte per sample | 1.8 s | half the voltage steps; readings can be one ADC step low |
| `--from`/`--to`: a time window | by length (1000 points: 0.4 s) | everything outside the window |
| `--overview N`: the scope thins the record | 0.4 s for 1002 points | detail between points |

- `--overview` keeps the lowest and highest sample of each stretch, so narrow
  spikes stay visible. With `--decimate` it keeps every Nth sample instead:
  evenly spaced, but spikes can vanish.
- The scope only thins to its own sizes (about 1000, 10,000, 100,000...) and
  rounds N down to one of them. N is at least 1000.
- `--fast` combines with either of the others; a window and an overview do not
  combine. A useful pair: an overview to find the event, then `--from`/`--to`
  around it.
- Do not take rise times, frequency, mean or RMS from an overview that keeps
  the peaks: its points are not evenly spaced samples.

## Older records and computed traces

- **History.** The scope keeps the records of earlier triggers. Stop it, ask
  how many it holds (`dl history`), and read one with `--back N`: 1 is the one
  before the newest. It stays until the scope runs again, also if you change
  settings meanwhile.
- **Math.** `dl math 1 1-2` makes MATH1 the difference of CH1 and CH2, also on
  a stopped record; `1+2`, `1*2`, `1` and `off` work too. `dl wave math1` reads
  it, with any of the options above. MATH1 takes channels 1 and 2, MATH2 takes
  3 and 4. A saved setup does not include math.
- **Spectrum.** `dl math 1 fft1`, then `dl spectrum 1`. The window and the
  number of points are those of the scope's MATH menu. The scope computes it
  from every Nth sample so the whole record fits, without filtering first: a
  signal above half that lower rate appears at a wrong, lower frequency. Use a
  faster timebase if in doubt. The record must have at least as many samples as
  the FFT has points.
- F1.12 computes a product wrongly when a channel has an offset: it counts the
  offset twice. Set both offsets to 0, or multiply the two captures yourself.
- A math trace with manual scale has steps as coarse as that scale.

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
target/release/dl show                        # vertical, timebase, trigger, acquisition
target/release/dl wave 1 2 -o ch12.csv       # time_s,ch1_v,ch2_v from one record
target/release/dl wave 1 --single 5          # wait up to 5 s for a trigger, then read
target/release/dl wave 1 --overview 1000     # the whole record, thinned
target/release/dl wave 1 --from -20e-6 --to 50e-6   # seconds from the trigger
target/release/dl wave 1 --fast              # half the voltage detail, twice the speed
target/release/dl wave 1 --back 3            # three triggers ago (dl stop; dl history)
target/release/dl math 1 1-2                 # MATH1 = CH1 - CH2; then dl wave math1
target/release/dl single 10                  # exit 2 if no trigger
target/release/dl screenshot screen.png
target/release/dl save-setup -o bench.setup   # one command group per line
target/release/dl restore-setup bench.setup   # exit 2 if a group is rejected
target/release/dl query ":TIMebase:TDIV?"
target/release/dl write ":TIMebase:TDIV 2us" # reports the scope's error, if any
```

`--port` / `DL_PORT` and `--baud` / `DL_BAUD` select the link (default
`/dev/ttyUSB0`, 57600).

### Device profiles

A profile names a scope, its port and what its rating plate says, and records
the model, firmware and options it reports. `*IDN?` cannot tell units apart
(it always reports serial 0), so the name is the identity; the recorded
replies only flag a firmware or option change.

```sh
dl device add bench --model 701610 --suffix -XX-X-X1/Z --serial 12AB34567 --asset-tag LAB-01
dl device list
dl -d bench wave 1 -o ch1.csv     # port and baud from the profile; warns on a firmware change
dl device check bench             # exit 2 if the scope reports something else
dl device check bench --record    # accept what it reports now
```

Profiles live in `$XDG_CONFIG_HOME/yokogawa-dl/devices.toml` (or
`~/.config/...`; `DL_DEVICES` overrides). `--device` / `DL_DEVICE` selects one;
an explicit `--port` or `--baud` still wins.

```rust
let mut scope = yokogawa_dl::Scope::open_serial("/dev/ttyUSB0", 57600)?;
scope.set_timebase(2e-6)?;
scope.set_vdiv(1, 0.5)?;
scope.set_trigger_source(yokogawa_dl::TriggerSource::Channel(1))?;
scope.set_trigger_level(0.2)?;
if scope.single(std::time::Duration::from_secs(5))? {
    let wave = scope.capture(1)?;
    println!("{} V p-p", wave.peak_to_peak());
}
// Or choose what to download:
use yokogawa_dl::{Span, Transfer};
let overview = scope.capture_many_with(&[1], &Transfer::overview(1000))?;
let part = Transfer { span: Span::Time { from: -20e-6, to: 50e-6 }, ..Transfer::default() };
let part = scope.capture_many_with(&[1], &part)?;
```

### C

```sh
cargo build --release -p yokogawa-dl-c
cc -Icrates/yokogawa-dl-c/include crates/yokogawa-dl-c/examples/capture.c \
   target/release/libyokogawa_dl.a -lpthread -ldl -lm -o capture
./capture /dev/ttyUSB0
```

Settings come as `dl_<name>` / `dl_set_<name>` pairs; keyword settings use
the scope's text (`"DC"`, `"AUTO"`, `"RISE"`). `examples/settings.c` round-trips
them all. Functions return 0 or a negative `DL_ERR_*` code; `dl_last_error()` describes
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
    scope.timebase = 2e-6            # global settings are properties
    scope.set_vdiv(1, 0.5)           # per-channel settings are methods
    scope.trigger_level = 0.2
    if scope.single(5.0):
        wave = scope.capture(1)      # .volts, .times(), .dt, .t0, .to_csv()
        part = scope.capture(1, start=-20e-6, stop=50e-6)   # or overview=1000, fast=True
    ch12 = dl.to_csv_many(scope.capture_many([1, 2]))
    open("screen.png", "wb").write(scope.screenshot())
    saved = scope.save_setup()       # restore_setup(saved) returns rejected groups
```

Errors: `TimeoutError` (no reply), `dl.ScopeError` (scope rejected a command),
`dl.DlError` (everything else).

## MCP server

`dl-mcp` lets an AI agent use the scope over the Model Context Protocol
(stdio). It is read-only unless started with `--allow-write`:

- read-only: `identify` (with the device profile and any firmware change),
  `show`, `measure`, `capture` (statistics plus a CSV path), `screenshot` (PNG
  image), `history`, `spectrum`, `errors`, `save_setup`, `query`, `devices`, `disconnect`
- `--allow-write` adds: `configure`, `start`, `stop`, `single`,
  `restore_setup`, `write`

Read-only means no setting changes. `capture` and `screenshot` still pause a
running scope for the transfer, then restart it.

`query` only passes messages whose every `;` part is a query, and refuses
queries that act (`*CAL?`, `*TST?`, `:SSTart?`) or send binary data.
`capture` takes the options from "Faster captures" and refuses transfers
estimated over 60 s (`max_seconds`). The port is
opened on first use and held; `disconnect` frees it for the CLI, and a second
program on the port gets a "port busy" error. Captures, screenshots and
setups go to `$XDG_DATA_HOME/yokogawa-dl` (`--out-dir` / `DL_OUT_DIR`).

```sh
cargo install --path crates/dl-mcp
claude mcp add dl -- dl-mcp --device bench              # read-only
claude mcp add dl-rw -- dl-mcp --device bench --allow-write
```

If the MCP client runs servers with its own `XDG_CONFIG_HOME`, pass
`-e DL_DEVICES=~/.config/yokogawa-dl/devices.toml` so `--device` finds the
profile.

benchmate's MCP server already includes these tools, so run one or the other:
only one program can have the port. The crate is also a library (`dl_mcp`) for
a server that adds its own tools.

`skills/yokogawa-dl/SKILL.md` is an agent skill to go with it: which interface
to use, the save-then-restore workflow, the scope's surprises, and link
troubleshooting. Copy or link it into the agent's skills directory.

## Tests

```sh
cargo test --workspace                                   # no hardware needed
DL_PORT=/dev/ttyUSB0 cargo test -p yokogawa-dl -- --ignored --test-threads=1
DL_PORT=/dev/ttyUSB0 pytest python/tests                 # after installing the wheel
```

`tests/recorded.rs` replays conversations recorded from a real DL1640
(`tests/recordings/`), and fails if the library sends anything different from
what the scope answered then. After a deliberate change to the commands sent,
record them again (this changes settings, then restores them):

```sh
DL_PORT=/dev/ttyUSB0 cargo test -p yokogawa-dl --test recorded -- --ignored
```

CI runs everything that needs no scope.

The hardware tests need a trace on CH1 and leave the run state as they found
it. The Python suite sends one bad command on purpose, so clear the error box
on the scope with ESC afterwards.

## License

MIT, see [LICENSE](LICENSE).
