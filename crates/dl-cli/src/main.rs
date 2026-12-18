use std::process::ExitCode;

use clap::{Parser, Subcommand};
use yokogawa_dl::{Measure, Scope};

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
    /// Download a channel's record as CSV (time_s,volts). Stops the scope for
    /// the transfer if it is running, then restarts it.
    Wave {
        channel: u8,
        /// Write to this file instead of stdout.
        #[arg(long, short)]
        out: Option<std::path::PathBuf>,
    },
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
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dl: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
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
        Command::Wave { channel, out } => {
            let wave = scope.capture(channel)?;
            eprintln!(
                "CH{channel}: {} points, dt {:.3e} s, {:.4} V p-p, {:.4} V rms",
                wave.volts.len(),
                wave.dt,
                wave.peak_to_peak(),
                wave.rms()
            );
            match out {
                Some(path) => std::fs::write(path, wave.to_csv())?,
                None => print!("{}", wave.to_csv()),
            }
        }
        Command::Start => scope.start()?,
        Command::Stop => scope.stop()?,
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
    Ok(())
}
