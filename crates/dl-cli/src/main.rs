use std::process::ExitCode;

use clap::{Parser, Subcommand};
use std::time::Duration;

use yokogawa_dl::{
    Device, Devices, MathOp, Measure, Scope, Setup, Span, Transfer, parse_trace, to_csv_many,
    trace_name,
};

/// Control a Yokogawa DL-series oscilloscope over RS-232.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Serial port of the USB-RS232 adapter [default: the device profile's,
    /// else /dev/ttyUSB0].
    #[arg(long, short, env = "DL_PORT")]
    port: Option<String>,
    /// Baud rate; must match MISC > Remote Cntl on the scope [default: the
    /// device profile's, else 57600].
    #[arg(long, short, env = "DL_BAUD")]
    baud: Option<u32>,
    /// Device profile to use (see `dl device`). Warns if the scope reports a
    /// different firmware or model than the profile recorded.
    #[arg(long, short, env = "DL_DEVICE")]
    device: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the scope's identity (*IDN?).
    Idn,
    /// Send a query and print the reply, e.g. `dl query ":TIMebase:TDIV?"`.
    Query { command: String },
    /// Send a setting command and report any error the scope queues.
    Write { command: String },
    /// Print automated measurements for a channel, e.g. `dl measure 1 pp rms freq`.
    Measure {
        channel: u8,
        #[arg(required = true)]
        what: Vec<String>,
    },
    /// Download channel records as CSV (time_s,ch1_v,...), all from one frozen
    /// record. Stops the scope for the transfer if it is running, then
    /// restarts it. With --single, arms one single-shot acquisition first.
    Wave {
        /// 1 to 4, math1 or math2.
        #[arg(required = true, value_parser = trace_arg)]
        channels: Vec<u8>,
        /// Write to this file instead of stdout.
        #[arg(long, short)]
        out: Option<std::path::PathBuf>,
        /// Arm a single-shot acquisition and wait this many seconds for the
        /// trigger before reading. Leaves the trigger mode at SINGLE.
        #[arg(long, value_name = "SECONDS")]
        single: Option<f64>,
        #[command(flatten)]
        transfer: TransferArgs,
    },
    /// Print how many older records the scope holds, for `wave --back`. Stop
    /// the scope first (`dl stop`): a running one holds none.
    History,
    /// Print or set what MATH1 or MATH2 computes, e.g. `dl math 1 1-2`.
    /// Read the result with `dl wave math1`. save-setup does not include it.
    Math {
        /// 1 or 2.
        math: u8,
        /// 1+2, 1-2, 1*2, 1 (the channel itself), fft1 or off. MATH1 takes
        /// channels 1 and 2, MATH2 takes 3 and 4.
        op: Option<String>,
    },
    /// Download the spectrum from MATH1 or MATH2 as CSV (freq_hz,db), after
    /// e.g. `dl math 1 fft1`.
    Spectrum {
        /// 1 or 2.
        math: u8,
        /// Write to this file instead of stdout.
        #[arg(long, short)]
        out: Option<std::path::PathBuf>,
    },
    /// Print the vertical, timebase, trigger and acquisition setup.
    Show,
    /// Arm one single-shot acquisition and wait for the trigger (exit 2 if
    /// it did not trigger). Leaves the trigger mode at SINGLE.
    Single {
        /// Seconds to wait for the trigger.
        #[arg(default_value_t = 10.0)]
        seconds: f64,
    },
    /// Save the screen as a colour PNG.
    Screenshot { out: std::path::PathBuf },
    /// Print the setup (*LRN?) as one command group per line, or save it.
    SaveSetup {
        #[arg(long, short)]
        out: Option<std::path::PathBuf>,
    },
    /// Replay a setup saved with save-setup (exit 2 if any group is rejected).
    RestoreSetup { file: std::path::PathBuf },
    /// Empty and print the scope's error queue.
    Errors,
    /// Start acquisition.
    Start,
    /// Stop acquisition.
    Stop,
    /// Named device profiles ($XDG_CONFIG_HOME/yokogawa-dl/devices.toml, or
    /// DL_DEVICES).
    Device {
        #[command(subcommand)]
        action: DeviceAction,
    },
}

/// What to download of the record. The default is all of it, at full
/// resolution (about 2900 points/s at 57600 baud).
#[derive(clap::Args)]
struct TransferArgs {
    /// Only from this time on, in seconds from the trigger, e.g. -20e-6.
    #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
    from: Option<f64>,
    /// Only up to this time, in seconds from the trigger.
    #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
    to: Option<f64>,
    /// The whole record thinned by the scope to at most about this many points
    /// (1000 or more), keeping the peaks. Its mean and RMS are not the signal's.
    #[arg(long, value_name = "POINTS", conflicts_with_all = ["from", "to"])]
    overview: Option<u32>,
    /// Thin by keeping every Nth sample instead; spikes can vanish.
    #[arg(long, requires = "overview")]
    decimate: bool,
    /// One byte per sample: twice the speed, half the voltage steps.
    #[arg(long)]
    fast: bool,
    /// An older record: 1 is the one before the newest, up to `dl history`.
    #[arg(long, value_name = "N", default_value_t = 0, conflicts_with = "single")]
    back: u32,
}

fn trace_arg(text: &str) -> Result<u8, String> {
    parse_trace(text).ok_or_else(|| "expected 1 to 4, math1 or math2".into())
}

/// `None` for "off".
fn math_arg(text: &str) -> Result<Option<MathOp>, String> {
    if text.eq_ignore_ascii_case("off") {
        return Ok(None);
    }
    let op = MathOp::parse(text);
    op.map(Some)
        .ok_or_else(|| format!("unknown math {text:?}: use 1+2, 1-2, 1*2, 1, fft1 or off"))
}

impl TransferArgs {
    fn transfer(&self) -> Transfer {
        Transfer {
            span: Span::pick(self.from, self.to, self.overview, !self.decimate),
            fast: self.fast,
            back: self.back,
        }
    }
}

#[derive(Subcommand)]
enum DeviceAction {
    /// List the profiles.
    List,
    /// Print a profile.
    Show { name: String },
    /// Add a profile for the scope on --port/--baud, recording the model,
    /// firmware and options it reports.
    Add {
        name: String,
        /// Model number from the rating plate, e.g. 701610.
        #[arg(long)]
        model: Option<String>,
        /// Suffix code from the rating plate, e.g. -AC-F-J1/Z.
        #[arg(long, allow_hyphen_values = true)]
        suffix: Option<String>,
        /// Serial number from the rating plate.
        #[arg(long)]
        serial: Option<String>,
        #[arg(long)]
        asset_tag: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        /// Do not query the scope.
        #[arg(long)]
        offline: bool,
    },
    /// Compare what the scope reports with the profile (exit 2 on a
    /// difference). --record stores the reported values instead.
    Check {
        name: String,
        #[arg(long)]
        record: bool,
    },
    /// Delete a profile.
    Remove { name: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("dl: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode, Box<dyn std::error::Error>> {
    // Profiles are only read when asked for, so a broken file cannot stop
    // plain commands.
    let wants_profiles = cli.device.is_some() || matches!(cli.command, Command::Device { .. });
    let devices_path = Devices::default_path().unwrap_or_default();
    let devices = if wants_profiles {
        if devices_path.as_os_str().is_empty() {
            return Err("cannot find a config directory (set DL_DEVICES)".into());
        }
        Devices::load(&devices_path)?
    } else {
        Devices::default()
    };
    let profile = match &cli.device {
        Some(name) => Some(devices.get(name)?.clone()),
        None => None,
    };
    let port = cli
        .port
        .or_else(|| profile.as_ref().map(|d| d.port.clone()))
        .unwrap_or_else(|| "/dev/ttyUSB0".into());
    let baud = cli
        .baud
        .or(profile.as_ref().map(|d| d.baud))
        .unwrap_or(57600);
    if let Command::Device { action } = cli.command {
        return device(action, devices, &devices_path, &port, baud);
    }
    let mut scope = Scope::open_serial(&port, baud)?;
    if let Some(device) = &profile {
        let id = scope.identify()?;
        for (what, recorded, reported) in [
            ("firmware", &device.firmware, &id.firmware),
            ("model", &device.idn_model, &id.model),
        ] {
            if let Some(recorded) = recorded.as_ref().filter(|r| *r != reported) {
                eprintln!(
                    "dl: warning: {} reports {what} {reported}, profile recorded {recorded} (dl device check --record)",
                    cli.device.as_deref().unwrap_or_default()
                );
            }
        }
    }
    match cli.command {
        Command::Device { .. } => unreachable!("handled above"),
        Command::Idn => println!("{}", scope.identify()?),
        Command::Query { command } => println!("{}", scope.query(&command)?),
        Command::Write { command } => scope.set(&command)?,
        Command::Measure { channel, what } => {
            for name in what {
                let m =
                    Measure::parse(&name).ok_or_else(|| format!("unknown measurement {name:?}"))?;
                println!("{}\t{}", m.mnemonic(), scope.measure(channel, m)?);
            }
        }
        Command::Wave {
            channels,
            out,
            single,
            transfer,
        } => {
            if let Some(seconds) = single {
                if !scope.single(Duration::from_secs_f64(seconds))? {
                    return Err(format!("no trigger within {seconds} s").into());
                }
            }
            let waves = scope.capture_many_with(&channels, &transfer.transfer())?;
            for w in &waves {
                eprintln!(
                    "{}: {} points, dt {:.3e} s, {:.4} V p-p, {:.4} V rms",
                    trace_name(w.channel).to_uppercase(),
                    w.volts.len(),
                    w.dt,
                    w.peak_to_peak(),
                    w.rms()
                );
            }
            let csv =
                to_csv_many(&waves).ok_or("channels returned records of different lengths")?;
            match out {
                Some(path) => std::fs::write(path, csv)?,
                None => print!("{csv}"),
            }
        }
        Command::History => println!("{}", scope.history()?),
        Command::Math { math, op } => {
            if let Some(text) = op {
                scope.set_math(math, math_arg(&text)?)?;
            }
            println!("{}", math_text(scope.math(math)?));
        }
        Command::Spectrum { math, out } => {
            let csv = scope.spectrum(math)?.to_csv();
            match out {
                Some(path) => std::fs::write(path, csv)?,
                None => print!("{csv}"),
            }
        }
        Command::Show => {
            println!(
                "timebase      {:e} s/div ({:e} S/s)",
                scope.timebase()?,
                scope.sample_rate()?
            );
            println!(
                "acquisition   {:?}, {} points, high resolution {}",
                scope.acquire_mode()?,
                scope.record_length()?,
                scope.high_resolution()?
            );
            println!(
                "trigger       {:?}, source {:?}, {:e} V, {:?}, at {}%",
                scope.trigger_mode()?,
                scope.trigger_source()?,
                scope.trigger_level()?,
                scope.trigger_slope()?,
                scope.trigger_position()?
            );
            for ch in 1..=4 {
                if !scope.displayed(ch)? {
                    println!("CH{ch}           off");
                    continue;
                }
                let bw = scope
                    .bandwidth(ch)?
                    .map_or("full".to_string(), |hz| format!("{hz:e} Hz"));
                println!(
                    "CH{ch}           {:e} V/div, {:?}, probe {}:1, offset {:e} V, position {} div, bandwidth {bw}",
                    scope.vdiv(ch)?,
                    scope.coupling(ch)?,
                    scope.probe(ch)?,
                    scope.offset(ch)?,
                    scope.position(ch)?
                );
            }
            for math in 1..=2 {
                println!("MATH{math}         {}", math_text(scope.math(math)?));
            }
            println!("running       {}", scope.is_running()?);
        }
        Command::Single { seconds } => {
            if !scope.single(Duration::from_secs_f64(seconds))? {
                eprintln!("no trigger within {seconds} s");
                return Ok(ExitCode::from(2));
            }
            println!("triggered");
        }
        Command::Start => scope.start()?,
        Command::Stop => scope.stop()?,
        Command::Screenshot { out } => std::fs::write(out, scope.screenshot()?)?,
        Command::SaveSetup { out } => {
            let text = scope.setup()?.to_text();
            match out {
                Some(path) => std::fs::write(path, text)?,
                None => print!("{text}"),
            }
        }
        Command::RestoreSetup { file } => {
            let setup = Setup::parse(&std::fs::read_to_string(file)?);
            let rejected = scope.restore_setup(&setup)?;
            for r in &rejected {
                eprintln!("rejected ({} {}): {}", r.code, r.message, r.group);
            }
            if !rejected.is_empty() {
                return Ok(ExitCode::from(2));
            }
        }
        Command::Errors => {
            let mut any = false;
            while let Some((code, message)) = scope.next_error()? {
                println!("{code}\t{message}");
                any = true;
            }
            if !any {
                println!("no errors");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn math_text(op: Option<MathOp>) -> String {
    op.map_or("off".into(), |op| op.to_string())
}

fn device(
    action: DeviceAction,
    mut devices: Devices,
    path: &std::path::Path,
    port: &str,
    baud: u32,
) -> Result<ExitCode, Box<dyn std::error::Error>> {
    match action {
        DeviceAction::List => {
            if devices.devices.is_empty() {
                eprintln!("no profiles in {}", path.display());
            }
            for (name, d) in &devices.devices {
                let product = d.product().unwrap_or("?");
                let firmware = d.firmware.as_deref().unwrap_or("?");
                println!(
                    "{name}\t{product}\t{}\t{}\tfirmware {firmware}",
                    d.port, d.baud
                );
            }
        }
        DeviceAction::Show { name } => {
            let d = devices.get(&name)?;
            let product = d.product().map(|p| format!(" ({p})")).unwrap_or_default();
            println!("[devices.{name}]{product}");
            print!("{}", toml::to_string_pretty(d)?);
        }
        DeviceAction::Add {
            name,
            model,
            suffix,
            serial,
            asset_tag,
            notes,
            offline,
        } => {
            if devices.devices.contains_key(&name) {
                return Err(format!(
                    "profile {name:?} exists; edit {} or remove it first",
                    path.display()
                )
                .into());
            }
            let mut d = Device::new(port, baud);
            (d.model, d.suffix, d.serial, d.asset_tag, d.notes) =
                (model, suffix, serial, asset_tag, notes);
            if !offline {
                Scope::open_serial(port, baud)?.reported()?.record(&mut d);
            }
            devices.devices.insert(name.clone(), d);
            devices.save(path)?;
            eprintln!("added {name} to {}", path.display());
        }
        DeviceAction::Check { name, record } => {
            let d = devices.get(&name)?;
            let reported = Scope::open_serial(&d.port, d.baud)?.reported()?;
            let drift = reported.drift(d);
            for x in &drift {
                let recorded = x.recorded.as_deref().unwrap_or("nothing");
                println!(
                    "{}: recorded {recorded}, scope reports {}",
                    x.field, x.reported
                );
            }
            if drift.is_empty() {
                println!("{name} matches its profile");
            } else if record {
                reported.record(devices.get_mut(&name)?);
                devices.save(path)?;
                println!("recorded");
            } else {
                return Ok(ExitCode::from(2));
            }
        }
        DeviceAction::Remove { name } => {
            devices.get(&name)?;
            devices.devices.remove(&name);
            devices.save(path)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_can_start_before_the_trigger() {
        let args = ["dl", "wave", "1", "--from", "-20e-6", "--to", "-1e-6"];
        let Command::Wave { transfer, .. } = Cli::try_parse_from(args).unwrap().command else {
            panic!("not wave");
        };
        assert_eq!(
            transfer.transfer().span,
            Span::Time {
                from: -20e-6,
                to: -1e-6
            }
        );
    }
}
