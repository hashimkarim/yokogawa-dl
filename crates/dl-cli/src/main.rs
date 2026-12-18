use std::process::ExitCode;

use clap::{Parser, Subcommand};
use std::time::Duration;

use yokogawa_dl::{Measure, Scope, Setup, to_csv_many};

/// Control a Yokogawa DL-series oscilloscope over RS-232.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Serial port of the USB-RS232 adapter.
    #[arg(long, short, default_value = "/dev/ttyUSB0", env = "DL_PORT")]
    port: String,
    /// Baud rate; must match MISC > Remote Cntl on the scope.
    #[arg(long, short, default_value_t = 57600, env = "DL_BAUD")]
    baud: u32,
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
        #[arg(required = true)]
        channels: Vec<u8>,
        /// Write to this file instead of stdout.
        #[arg(long, short)]
        out: Option<std::path::PathBuf>,
        /// Arm a single-shot acquisition and wait this many seconds for the
        /// trigger before reading. Leaves the trigger mode at SINGLE.
        #[arg(long, value_name = "SECONDS")]
        single: Option<f64>,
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
    let mut scope = Scope::open_serial(&cli.port, cli.baud)?;
    match cli.command {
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
        } => {
            if let Some(seconds) = single {
                if !scope.single(Duration::from_secs_f64(seconds))? {
                    return Err(format!("no trigger within {seconds} s").into());
                }
            }
            let waves = scope.capture_many(&channels)?;
            for w in &waves {
                eprintln!(
                    "CH{}: {} points, dt {:.3e} s, {:.4} V p-p, {:.4} V rms",
                    w.channel,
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
