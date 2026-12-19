---
name: yokogawa-dl
description: Measure, capture and screenshot signals on a Yokogawa DL-series oscilloscope (DL1640 and relatives) over RS-232, through the dl-mcp tools or the dl CLI. Use when the user asks to look at a signal on the scope, read a measurement, grab a waveform or screen, change scope settings, or debug the scope link (no reply, error 108, empty record, port busy).
---

# Yokogawa DL scope

The scope is slow (RS-232, about 2900 points/s) and shared with a person
standing at it. Read before you change anything, and put things back.

## Which interface

1. **dl-mcp tools** if they are loaded (`identify`, `show`, `capture`, ...).
   Without `--allow-write` you cannot change settings; ask the user to
   restart the server with it rather than working around it with `query`.
2. **`dl` CLI** otherwise: `dl -d <profile> show`, `dl measure 1 pp rms freq`,
   `dl wave 1 2 -o out.csv`, `dl screenshot screen.png`, `dl errors`.
   `dl device list` shows the profiles. The CLI cannot open the port while
   dl-mcp holds it: call the `disconnect` tool first.

## Workflow

1. `identify`, then `show`. Report a `changed_since_recorded` entry (new
   firmware or options) to the user instead of ignoring it.
2. Measure with `measure` (the scope's own numbers) before downloading data.
   Use `capture` when you need the waveform itself; it returns statistics and
   a CSV path, so read the CSV only for what the statistics cannot answer.
   For a long record, `capture` with `overview: 1000` first, then again with
   `from_s`/`to_s` around what you found. `fast: true` halves the time and the
   voltage detail. Do not take rise times, frequency, mean or RMS from an
   overview.
   If the event was a few triggers ago, stop the scope, ask `history`, and
   `capture` with `back`. For the voltage between two probes, set `math1: "1-2"`
   with `configure` and capture `math: [1]`; note what math1 was and put it
   back, because `save_setup` does not include it.
3. `screenshot` when the user's question is about what the screen shows
   (cursors, zoom, measurements on screen) or to check your setup visually.
4. Before changing settings, `save_setup` under a name; when done,
   `restore_setup` it unless the user wants the new setup kept.

## Behaviour that surprises

- **Capture and screenshot pause acquisition**: a running DL1640 sends an
  empty record and an empty image, so the tools stop it, read, and restart.
  Two calls see two different records; one `capture` of several channels
  reads them from the same record.
- **Any setting change clears the record.** Capture afterwards waits for a
  new acquisition; with a NORM trigger and no signal, that times out.
- **Writing the trigger mode starts acquisition**, even with an unchanged mode.
- **For a triggered event**, use `single` (write mode) and then `capture`.
  `single` leaves the trigger mode at SINGLE; set it back with `configure`.
- **Probe before V/div**: a probe change rescales V/div and trigger level.
  `configure` and `restore_setup` already order them; raw `write` does not.
- **Rejected commands leave an error box** on the scope screen until someone
  presses ESC. Tell the user when a command failed.
- **Long records are slow**: 1 M points is minutes. `capture` refuses over
  `max_seconds` (default 60); use an overview or a time window, or shorten
  `record_length`, rather than raising it.
- `*IDN?` reports serial 0 and may report a model code (701630) that the
  rating plate (701610) does not match. The profile holds the real identity.
- Setups cover acquisition, channels, timebase and trigger only, not
  measurements, zoom or math.

## Link trouble

| Symptom | Cause |
|---|---|
| Timeout, no reply at all | Null-modem adapter missing, wrong baud, or scope not set to RS232 under MISC > Remote Cntl |
| Error 108 on every command | Terminator: the scope must be set to LF, and nothing may send CR |
| "port busy" | dl-mcp, a dl process or a terminal has the port; `disconnect` or close it |
| Empty record | Scope was running; use `capture`, not a raw `:WAV:SEND?` |

Settings that work: RS232, 57600, 8-NO-1, Rx-Tx NO-NO, terminator LF.
Bridging pins 2 and 3 of the PC-side adapter echoes what is sent, which
separates a PC-side fault from a scope-side one.

Command syntax: the DL1600 communication manual, IM 701610-17E. A local
Markdown copy may exist under `docs/manual/` in the yokogawa-dl repository.
