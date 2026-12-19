//! The scope's MCP tools, as a library: the `dl-mcp` binary serves them, and
//! another server can offer them beside its own (see [`DlServer::with`],
//! [`DlServer::capture_record`] and [`DlServer::tool_router`]).

mod query;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use yokogawa_dl::{
    AcquireMode, Capture, Coupling, Device, Devices, Error, Measure, Reported, Scope, Setup, Slope,
    Span, Transfer, TriggerMode, TriggerSource, Waveform,
};

pub type SerialScope = Scope<Box<dyn yokogawa_dl::serialport::SerialPort>>;

/// The options that pick the scope and what may be done to it.
#[derive(clap::Args)]
pub struct ScopeArgs {
    /// Serial port [default: the device profile's, else /dev/ttyUSB0].
    #[arg(long, short, env = "DL_PORT")]
    port: Option<String>,
    /// Baud rate [default: the device profile's, else 57600].
    #[arg(long, short, env = "DL_BAUD")]
    baud: Option<u32>,
    /// Device profile from `dl device` to take the port, baud and recorded
    /// firmware from.
    #[arg(long, short, env = "DL_DEVICE")]
    device: Option<String>,
    /// Also offer the tools that change the scope's settings or run state.
    #[arg(long)]
    allow_write: bool,
    /// Where captures, screenshots and setups are saved
    /// [default: $XDG_DATA_HOME/yokogawa-dl or ~/.local/share/yokogawa-dl].
    #[arg(long, env = "DL_OUT_DIR")]
    out_dir: Option<PathBuf>,
}

/// What [`ScopeArgs`] and the device profile come to.
pub struct Config {
    pub port: String,
    pub baud: u32,
    /// The profile's name and the profile as it was at the start.
    pub device: Option<(String, Device)>,
    pub out_dir: PathBuf,
    pub allow_write: bool,
}

#[derive(Clone)]
pub struct DlServer {
    pub config: Arc<Config>,
    scope: Arc<Mutex<Option<SerialScope>>>,
    pub tool_router: ToolRouter<Self>,
}

/// A tool outcome: text for the agent, or an error it should read.
pub type Outcome = Result<CallToolResult, rmcp::ErrorData>;

pub fn ok_json(value: Value) -> Outcome {
    Ok(CallToolResult::success(vec![ContentBlock::text(
        serde_json::to_string_pretty(&value).unwrap_or_default(),
    )]))
}

pub fn fail(message: impl Into<String>) -> Outcome {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        message.into(),
    )]))
}

impl DlServer {
    /// Reads the device profile; the port is opened by the first tool that
    /// needs it.
    pub fn new(args: ScopeArgs) -> Result<DlServer, Box<dyn std::error::Error>> {
        let device = match &args.device {
            Some(name) => {
                let path = Devices::default_path().ok_or("no config directory (set DL_DEVICES)")?;
                Some((name.clone(), Devices::load(&path)?.get(name)?.clone()))
            }
            None => None,
        };
        let port = args
            .port
            .or_else(|| device.as_ref().map(|(_, d)| d.port.clone()))
            .unwrap_or_else(|| "/dev/ttyUSB0".into());
        let baud = args
            .baud
            .or(device.as_ref().map(|(_, d)| d.baud))
            .unwrap_or(57600);
        let tool_router = if args.allow_write {
            DlServer::read_tools() + DlServer::write_tools()
        } else {
            DlServer::read_tools()
        };
        Ok(DlServer {
            config: Arc::new(Config {
                port,
                baud,
                device,
                out_dir: args.out_dir.unwrap_or_else(data_dir),
                allow_write: args.allow_write,
            }),
            scope: Arc::new(Mutex::new(None)),
            tool_router,
        })
    }

    /// `/dev/ttyUSB0 at 57600 baud, read-only`
    pub fn describe(&self) -> String {
        let mode = if self.config.allow_write {
            "read-write"
        } else {
            "read-only"
        };
        format!("{} at {} baud, {mode}", self.config.port, self.config.baud)
    }

    /// Runs `f` on the scope in a blocking thread, opening the port first if
    /// needed. A timeout or garbled reply drops the connection, so late bytes
    /// cannot be read as the next reply.
    pub async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut SerialScope) -> yokogawa_dl::Result<T> + Send + 'static,
    ) -> Result<T, String> {
        let scope = self.scope.clone();
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = scope.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_none() {
                let opened = Scope::open_serial(&config.port, config.baud)
                    .map_err(|e| explain(&e, &config.port))?;
                *guard = Some(opened);
            }
            let result = f(guard.as_mut().expect("opened above"));
            if let Err(e) = &result {
                if matches!(
                    e,
                    Error::Timeout(_) | Error::Parse { .. } | Error::Io(_) | Error::Serial(_)
                ) {
                    *guard = None;
                }
            }
            result.map_err(|e| explain(&e, &config.port))
        })
        .await
        .map_err(|e| format!("scope task failed: {e}"))?
    }

    fn save(&self, kind: &str, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let dir = self.config.out_dir.join(kind);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(name);
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    /// Reads channels from one frozen record, with the setup and, if asked,
    /// the screen. Refuses a transfer estimated over `max_seconds` (60 s).
    pub async fn capture_record(
        &self,
        channels: Vec<u8>,
        screenshot: bool,
        max_seconds: Option<f64>,
    ) -> Result<Capture, String> {
        if channels.is_empty() {
            return Err("give at least one channel".into());
        }
        self.with(move |s| {
            check_duration(s, channels.len(), &Transfer::default(), max_seconds)?;
            s.capture_with_setup(&channels, screenshot)
        })
        .await
    }

    /// What the scope reports, and how that differs from the profile.
    pub async fn identity(&self) -> Result<Value, String> {
        let reported: Reported = self.with(|s| s.reported()).await?;
        let mut out = json!({
            "port": self.config.port,
            "baud": self.config.baud,
            "idn_model": reported.idn_model,
            "product": yokogawa_dl::product(&reported.idn_model),
            "firmware": reported.firmware,
            "options": reported.options,
        });
        if let Some((name, device)) = &self.config.device {
            let drift: Vec<Value> = reported
                .drift(device)
                .into_iter()
                .map(|d| json!({"field": d.field, "recorded": d.recorded, "reported": d.reported}))
                .collect();
            out["profile"] = json!({
                "name": name,
                "product": device.product(),
                "model": device.model,
                "suffix": device.suffix,
                "serial": device.serial,
                "asset_tag": device.asset_tag,
                "notes": device.notes,
                "changed_since_recorded": drift,
            });
        }
        Ok(out)
    }

    fn setup_path(&self, name: &str) -> Result<PathBuf, String> {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!(
                "setup name {name:?}: use letters, digits, - and _ only"
            ));
        }
        Ok(self
            .config
            .out_dir
            .join("setups")
            .join(format!("{name}.setup")))
    }
}

/// Error text with the fix an agent or user can act on.
fn explain(err: &Error, port: &str) -> String {
    match err {
        Error::Serial(e) if e.to_string().contains("busy") => format!(
            "serial port {port} is busy: another program has it open (the dl CLI, a terminal, \
             or another MCP server). Close it and retry."
        ),
        Error::Serial(e) => format!("cannot open {port}: {e}"),
        Error::Timeout(_) => format!(
            "{err}. Check the scope is on, MISC > Remote Cntl is RS232 at this baud with LF \
             terminator, and the null-modem adapter is in place."
        ),
        Error::Scope { .. } => {
            format!("{err}. The scope also shows an error box until someone presses ESC on it.")
        }
        _ => err.to_string(),
    }
}

/// Refuses a transfer estimated over `max_seconds` (60 s).
fn check_duration(
    s: &mut SerialScope,
    channels: usize,
    transfer: &Transfer,
    max_seconds: Option<f64>,
) -> yokogawa_dl::Result<()> {
    let limit = max_seconds.unwrap_or(60.0);
    let estimate = s.transfer_seconds(channels, transfer)?;
    if estimate > limit {
        return Err(Error::Argument(format!(
            "{channels} channels need about {estimate:.0} s over RS-232 (limit {limit} s). \
             Capture an overview or a time window, shorten the record (configure \
             record_length) or raise max_seconds."
        )));
    }
    Ok(())
}

fn stamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Per-channel statistics an agent can use without reading the CSV.
pub fn stats(waves: &[Waveform]) -> Vec<Value> {
    waves
        .iter()
        .map(|w| {
            let mean = w.volts.iter().sum::<f64>() / w.volts.len().max(1) as f64;
            json!({
                "channel": w.channel,
                "points": w.volts.len(),
                "dt_s": w.dt,
                "t0_s": w.t0,
                "min_v": w.min(),
                "max_v": w.max(),
                "pp_v": w.peak_to_peak(),
                "mean_v": mean,
                "rms_v": w.rms(),
            })
        })
        .collect()
}

/// A PNG as an image the agent can see.
pub fn png_block(png: &[u8]) -> ContentBlock {
    ContentBlock::image(
        base64::engine::general_purpose::STANDARD.encode(png),
        "image/png",
    )
}

#[derive(Deserialize, JsonSchema)]
struct MeasureArgs {
    /// Channel 1-4.
    channel: u8,
    /// Measurements: pp, max, min, high, low, rms, mean, sdev, freq, period,
    /// rise, fall, pwid (positive width), nwid, duty (the scope's own values).
    items: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
struct CaptureArgs {
    /// Channels 1-4 to read from one frozen record.
    channels: Vec<u8>,
    /// Only samples from this time on, in seconds from the trigger (negative:
    /// before it).
    from_s: Option<f64>,
    /// Only samples up to this time, in seconds from the trigger.
    to_s: Option<f64>,
    /// The whole record thinned by the scope to at most about this many points
    /// (1000 or more), keeping the peaks: quick to find an event in a long
    /// record, but not for rise times, frequency, mean or RMS. Not with from_s or
    /// to_s.
    overview: Option<u32>,
    /// Thin by keeping every Nth sample instead of the peaks (default false).
    decimate: Option<bool>,
    /// One byte per sample: twice the speed, half the voltage steps
    /// (default false).
    fast: Option<bool>,
    /// Refuse if the estimated transfer takes longer than this
    /// (default 60 s; RS-232 moves about 2900 points/s).
    max_seconds: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
struct SaveArgs {
    /// Setup name (letters, digits, - and _). Saved under the server's
    /// output directory.
    name: String,
    /// Replace an existing setup of that name (default false).
    overwrite: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct NameArgs {
    /// Setup name (letters, digits, - and _). Saved under the server's
    /// output directory.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct CommandArgs {
    /// Command text, e.g. ":TIMebase:TDIV?". No CR/LF.
    command: String,
}

#[derive(Deserialize, JsonSchema)]
struct SingleArgs {
    /// Seconds to wait for the trigger.
    seconds: f64,
}

#[derive(Deserialize, JsonSchema)]
struct ChannelSettings {
    /// Channel 1-4.
    channel: u8,
    displayed: Option<bool>,
    /// Probe attenuation (1, 10, 100, ...). Applied before vdiv: a probe
    /// change rescales V/div.
    probe: Option<u32>,
    /// Volts per division at the probe tip.
    vdiv: Option<f64>,
    /// "AC", "DC" or "GND".
    coupling: Option<String>,
    /// Offset in volts.
    offset: Option<f64>,
    /// Vertical position in divisions.
    position: Option<f64>,
    /// Bandwidth limit in Hz, or 0 for full bandwidth.
    bandwidth_hz: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
struct ConfigureArgs {
    /// Seconds per division.
    timebase: Option<f64>,
    /// Record length in points.
    record_length: Option<u64>,
    /// "NORM", "AVER" or "ENV".
    acquire_mode: Option<String>,
    high_resolution: Option<bool>,
    /// "1"-"4", "EXT" or "LINE".
    trigger_source: Option<String>,
    /// Trigger level in volts.
    trigger_level: Option<f64>,
    /// "RISE", "FALL" or "BOTH".
    trigger_slope: Option<String>,
    /// Trigger position in percent of the screen.
    trigger_position: Option<f64>,
    /// "AUTO", "ALEV", "NORM", "SING" or "NSIN". Applied last: writing the
    /// trigger mode starts acquisition.
    trigger_mode: Option<String>,
    channels: Option<Vec<ChannelSettings>>,
}

#[tool_router(router = read_tools)]
impl DlServer {
    /// Identify the scope (*IDN?, *OPT?) and compare with the device profile
    /// the server was started with, if any.
    #[tool(annotations(read_only_hint = true))]
    async fn identify(&self) -> Outcome {
        match self.identity().await {
            Ok(v) => ok_json(v),
            Err(e) => fail(e),
        }
    }

    /// The vertical, timebase, trigger and acquisition setup, and whether the
    /// scope is running.
    #[tool(annotations(read_only_hint = true))]
    async fn show(&self) -> Outcome {
        match self.with(snapshot).await {
            Ok(v) => ok_json(v),
            Err(e) => fail(e),
        }
    }

    /// The scope's automated measurements for one channel. Unmeasurable
    /// values come back as null.
    #[tool(annotations(read_only_hint = true))]
    async fn measure(&self, Parameters(args): Parameters<MeasureArgs>) -> Outcome {
        let mut wanted = Vec::new();
        for name in &args.items {
            match Measure::parse(name) {
                Some(m) => wanted.push((name.clone(), m)),
                None => return fail(format!("unknown measurement {name:?}")),
            }
        }
        let channel = args.channel;
        let result = self
            .with(move |s| {
                let mut out = serde_json::Map::new();
                for (name, m) in wanted {
                    let v = s.measure(channel, m)?;
                    out.insert(name, if v.is_finite() { json!(v) } else { Value::Null });
                }
                Ok(Value::Object(out))
            })
            .await;
        match result {
            Ok(v) => ok_json(json!({"channel": channel, "values": v})),
            Err(e) => fail(e),
        }
    }

    /// Download channel records from one frozen record into a CSV file
    /// (time_s,ch1_v,...) and return per-channel statistics and the path.
    /// Pauses a running scope for the transfer and restarts it. Does not
    /// arm a trigger: use single (write mode) for a triggered record.
    #[tool(annotations(read_only_hint = true))]
    async fn capture(&self, Parameters(args): Parameters<CaptureArgs>) -> Outcome {
        if args.overview.is_some() && (args.from_s.is_some() || args.to_s.is_some()) {
            return fail("give overview or from_s/to_s, not both");
        }
        let peaks = !args.decimate.unwrap_or(false);
        let transfer = Transfer {
            span: Span::pick(args.from_s, args.to_s, args.overview, peaks),
            fast: args.fast.unwrap_or(false),
        };
        let result = self
            .with(move |s| {
                check_duration(s, args.channels.len(), &transfer, args.max_seconds)?;
                s.capture_many_with(&args.channels, &transfer)
            })
            .await;
        let waves = match result {
            Ok(w) => w,
            Err(e) => return fail(e),
        };
        let Some(csv) = yokogawa_dl::to_csv_many(&waves) else {
            return fail("channels returned records of different lengths");
        };
        let names: Vec<String> = waves.iter().map(|w| w.channel.to_string()).collect();
        let file = format!("capture-{}-ch{}.csv", stamp(), names.join("-"));
        let path = match self.save("captures", &file, csv.as_bytes()) {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        ok_json(json!({"csv": path, "channels": stats(&waves)}))
    }

    /// The scope's screen as a PNG image (also saved to a file). Pauses a
    /// running scope for the capture, so the image shows the frozen record.
    #[tool(annotations(read_only_hint = true))]
    async fn screenshot(&self) -> Outcome {
        let png = match self.with(|s| s.screenshot()).await {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        let path = match self.save("screenshots", &format!("screen-{}.png", stamp()), &png) {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        Ok(CallToolResult::success(vec![
            png_block(&png),
            ContentBlock::text(format!("saved {}", path.display())),
        ]))
    }

    /// Empty the scope's error queue and return its entries. The error box on
    /// the scope's screen stays until someone presses ESC.
    #[tool(annotations(read_only_hint = true))]
    async fn errors(&self) -> Outcome {
        let result = self
            .with(|s| {
                let mut out = Vec::new();
                while let Some((code, message)) = s.next_error()? {
                    out.push(json!({"code": code, "message": message}));
                }
                Ok(out)
            })
            .await;
        match result {
            Ok(v) => ok_json(json!(v)),
            Err(e) => fail(e),
        }
    }

    /// Save the front-panel setup (*LRN?: acquisition, channels, timebase,
    /// trigger) under a name, to restore later. Measurements, zoom and math
    /// are not included.
    #[tool(annotations(read_only_hint = true))]
    async fn save_setup(&self, Parameters(args): Parameters<SaveArgs>) -> Outcome {
        let path = match self.setup_path(&args.name) {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        if path.exists() && !args.overwrite.unwrap_or(false) {
            return fail(format!(
                "a setup named {:?} exists; pick another name or pass overwrite",
                args.name
            ));
        }
        let setup = match self.with(|s| s.setup()).await {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match self.save("setups", &name, setup.to_text().as_bytes()) {
            Ok(p) => ok_json(json!({"saved": p, "groups": setup.groups.len()})),
            Err(e) => fail(e),
        }
    }

    /// Send a read-only query, e.g. ":TIMebase:TDIV?" or ":MEASure:CHANnel1:PTOPeak:VALue?".
    /// Every ';'-separated part must be a query; queries that act (*CAL?,
    /// *TST?, :SSTart?) and binary transfers are refused.
    #[tool(annotations(read_only_hint = true))]
    async fn query(&self, Parameters(args): Parameters<CommandArgs>) -> Outcome {
        if let Err(e) = query::check_read_only(&args.command) {
            return fail(e);
        }
        match self.with(move |s| s.query(&args.command)).await {
            Ok(reply) => ok_json(json!({"reply": reply})),
            Err(e) => fail(e),
        }
    }

    /// Device profiles from `dl device` (rating-plate data, recorded firmware).
    #[tool(annotations(read_only_hint = true))]
    async fn devices(&self) -> Outcome {
        let Some(path) = Devices::default_path() else {
            return fail("no config directory (set DL_DEVICES)");
        };
        match Devices::load(&path) {
            Ok(d) => ok_json(json!({
                "file": path,
                "devices": serde_json::to_value(&d.devices).unwrap_or_default(),
            })),
            Err(e) => fail(e.to_string()),
        }
    }

    /// Close the serial port so another program (the dl CLI) can use it. The
    /// next tool call opens it again.
    #[tool(annotations(read_only_hint = true))]
    async fn disconnect(&self) -> Outcome {
        let scope = self.scope.clone();
        let _ = tokio::task::spawn_blocking(move || {
            scope.lock().unwrap_or_else(|p| p.into_inner()).take();
        })
        .await;
        ok_json(json!({"disconnected": self.config.port}))
    }
}

#[tool_router(router = write_tools)]
impl DlServer {
    /// Change settings. Only the fields given are changed; each is checked
    /// against the scope's error queue. Order: channel probe, other channel
    /// settings, timebase, acquisition, trigger, trigger mode (which starts
    /// acquisition). Any setting change clears the current record. Returns
    /// the settings as read back ("now"): the scope may clamp a value it
    /// accepted.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn configure(&self, Parameters(args): Parameters<ConfigureArgs>) -> Outcome {
        let result = self
            .with(move |s| {
                let (applied, failed) = apply(s, args);
                Ok((applied, failed, snapshot(s)?))
            })
            .await;
        match result {
            Ok((applied, failed, now)) => {
                let out = json!({"applied": applied, "failed": failed, "now": now});
                if failed.is_empty() {
                    ok_json(out)
                } else {
                    fail(out.to_string())
                }
            }
            Err(e) => fail(e),
        }
    }

    /// Start acquisition.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn start(&self) -> Outcome {
        match self.with(|s| s.start()).await {
            Ok(()) => ok_json(json!({"running": true})),
            Err(e) => fail(e),
        }
    }

    /// Stop acquisition, freezing the record.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn stop(&self) -> Outcome {
        match self.with(|s| s.stop()).await {
            Ok(()) => ok_json(json!({"running": false})),
            Err(e) => fail(e),
        }
    }

    /// Arm one single-shot acquisition and wait for the trigger. Leaves the
    /// trigger mode at SINGLE and the record frozen for capture.
    #[tool(annotations(destructive_hint = false))]
    async fn single(&self, Parameters(args): Parameters<SingleArgs>) -> Outcome {
        if !(args.seconds.is_finite() && args.seconds > 0.0) {
            return fail("seconds must be positive");
        }
        let wait = Duration::from_secs_f64(args.seconds);
        match self.with(move |s| s.single(wait)).await {
            Ok(triggered) => ok_json(json!({"triggered": triggered})),
            Err(e) => fail(e),
        }
    }

    /// Restore a setup saved with save_setup (about 15 s), then read it back.
    /// Reports any command group the scope refused or that reads back
    /// differently; the rest still apply.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn restore_setup(&self, Parameters(args): Parameters<NameArgs>) -> Outcome {
        let path = match self.setup_path(&args.name) {
            Ok(p) => p,
            Err(e) => return fail(e),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return fail(format!("{}: {e}", path.display())),
        };
        let setup = Setup::parse(&text);
        let result = self
            .with(move |s| {
                let rejected = s.restore_setup(&setup)?;
                let now = s.setup()?;
                let differs: Vec<String> = setup
                    .groups
                    .iter()
                    .filter(|g| !now.groups.contains(g))
                    .cloned()
                    .collect();
                Ok((rejected, differs))
            })
            .await;
        match result {
            Ok((rejected, differs)) if rejected.is_empty() && differs.is_empty() => {
                ok_json(json!({"restored": path, "verified": true}))
            }
            Ok((rejected, differs)) if rejected.is_empty() => {
                fail(json!({"restored": path, "reads_back_differently": differs}).to_string())
            }
            Ok((rejected, _)) => fail(
                json!({
                    "restored_except": rejected
                        .iter()
                        .map(|r| json!({"code": r.code, "message": r.message, "group": r.group}))
                        .collect::<Vec<_>>()
                })
                .to_string(),
            ),
            Err(e) => fail(e),
        }
    }

    /// Send any setting command (no reply expected), e.g. ":TIMebase:TDIV 2us".
    /// Fails if the scope queues an error.
    #[tool(annotations(destructive_hint = true))]
    async fn write(&self, Parameters(args): Parameters<CommandArgs>) -> Outcome {
        match self.with(move |s| s.set(&args.command)).await {
            Ok(()) => ok_json(json!({"ok": true})),
            Err(e) => fail(e),
        }
    }
}

/// The settings `show` reports.
fn snapshot(s: &mut SerialScope) -> yokogawa_dl::Result<Value> {
    let mut channels = Vec::new();
    for ch in 1..=4 {
        if !s.displayed(ch)? {
            channels.push(json!({"channel": ch, "displayed": false}));
            continue;
        }
        channels.push(json!({
            "channel": ch,
            "displayed": true,
            "vdiv": s.vdiv(ch)?,
            "probe": s.probe(ch)?,
            "coupling": s.coupling(ch)?.keyword(),
            "offset": s.offset(ch)?,
            "position_div": s.position(ch)?,
            "bandwidth_hz": s.bandwidth(ch)?,
        }));
    }
    Ok(json!({
        "running": s.is_running()?,
        "timebase_s_per_div": s.timebase()?,
        "sample_rate": s.sample_rate()?,
        "record_length": s.record_length()?,
        "acquire_mode": s.acquire_mode()?.keyword(),
        "high_resolution": s.high_resolution()?,
        "trigger": {
            "mode": s.trigger_mode()?.keyword(),
            "source": s.trigger_source()?.keyword(),
            "level": s.trigger_level()?,
            "slope": s.trigger_slope()?.keyword(),
            "position_percent": s.trigger_position()?,
        },
        "channels": channels,
    }))
}

/// Applies `args` in a safe order and reports what worked and what did not.
fn apply(s: &mut SerialScope, args: ConfigureArgs) -> (Vec<String>, Vec<String>) {
    let mut applied = Vec::new();
    let mut failed = Vec::new();
    let mut step = |name: String, r: yokogawa_dl::Result<()>| match r {
        Ok(()) => applied.push(name),
        Err(e) => failed.push(format!("{name}: {e}")),
    };
    fn keyword<K>(parse: fn(&str) -> Option<K>, text: &str) -> yokogawa_dl::Result<K> {
        parse(text).ok_or_else(|| Error::Argument(format!("unknown value {text:?}")))
    }
    for c in args.channels.iter().flatten() {
        let ch = c.channel;
        if let Some(p) = c.probe {
            step(format!("ch{ch}.probe"), s.set_probe(ch, p));
        }
    }
    for c in args.channels.iter().flatten() {
        let ch = c.channel;
        if let Some(on) = c.displayed {
            step(format!("ch{ch}.displayed"), s.set_displayed(ch, on));
        }
        if let Some(v) = c.vdiv {
            step(format!("ch{ch}.vdiv"), s.set_vdiv(ch, v));
        }
        if let Some(text) = &c.coupling {
            step(
                format!("ch{ch}.coupling"),
                keyword(Coupling::parse, text).and_then(|k| s.set_coupling(ch, k)),
            );
        }
        if let Some(v) = c.offset {
            step(format!("ch{ch}.offset"), s.set_offset(ch, v));
        }
        if let Some(v) = c.position {
            step(format!("ch{ch}.position"), s.set_position(ch, v));
        }
        if let Some(hz) = c.bandwidth_hz {
            let limit = (hz > 0.0).then_some(hz);
            step(format!("ch{ch}.bandwidth"), s.set_bandwidth(ch, limit));
        }
    }
    if let Some(v) = args.timebase {
        step("timebase".into(), s.set_timebase(v));
    }
    if let Some(v) = args.record_length {
        step("record_length".into(), s.set_record_length(v));
    }
    if let Some(text) = &args.acquire_mode {
        step(
            "acquire_mode".into(),
            keyword(AcquireMode::parse, text).and_then(|k| s.set_acquire_mode(k)),
        );
    }
    if let Some(on) = args.high_resolution {
        step("high_resolution".into(), s.set_high_resolution(on));
    }
    if let Some(text) = &args.trigger_source {
        step(
            "trigger_source".into(),
            keyword(TriggerSource::parse, text).and_then(|k| s.set_trigger_source(k)),
        );
    }
    if let Some(v) = args.trigger_level {
        step("trigger_level".into(), s.set_trigger_level(v));
    }
    if let Some(text) = &args.trigger_slope {
        step(
            "trigger_slope".into(),
            keyword(Slope::parse, text).and_then(|k| s.set_trigger_slope(k)),
        );
    }
    if let Some(v) = args.trigger_position {
        step("trigger_position".into(), s.set_trigger_position(v));
    }
    if let Some(text) = &args.trigger_mode {
        step(
            "trigger_mode".into(),
            keyword(TriggerMode::parse, text).and_then(|k| s.set_trigger_mode(k)),
        );
    }
    (applied, failed)
}

#[tool_handler(
    router = self.tool_router,
    name = "dl-mcp",
    instructions = "Controls a Yokogawa DL-series oscilloscope over RS-232 (slow: about \
        2900 points/s). capture and screenshot pause a running scope and restart it. Any \
        setting change clears the record; the trigger mode write starts acquisition. A \
        rejected command also leaves an error box on the scope's screen that only ESC on \
        the scope clears, so tell the user. Write tools exist only if the server was \
        started with --allow-write."
)]
impl ServerHandler for DlServer {}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("yokogawa-dl")
}
