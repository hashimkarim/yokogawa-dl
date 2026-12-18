//! Runs against a real scope: `DL_PORT=/dev/ttyUSB0 cargo test -- --ignored`.
//! Needs a visible trace on CH1. Leaves the scope's run state as it found it.

use yokogawa_dl::{Measure, Scope};

fn open() -> Scope<Box<dyn yokogawa_dl::serialport::SerialPort>> {
    let port = std::env::var("DL_PORT").expect("set DL_PORT to the scope's serial port");
    let baud = std::env::var("DL_BAUD")
        .ok()
        .and_then(|b| b.parse().ok())
        .unwrap_or(57600);
    Scope::open_serial(&port, baud).expect("open scope")
}

#[test]
#[ignore = "needs a scope on DL_PORT"]
fn identifies_as_yokogawa() {
    assert_eq!(open().identify().unwrap().maker, "YOKOGAWA");
}

/// The WORD scaling must reproduce the scope's own MAX/MIN of the same record.
#[test]
#[ignore = "needs a scope on DL_PORT"]
fn waveform_scaling_matches_the_scopes_own_measurement() {
    let mut s = open();
    let was_running = s.is_running().unwrap();
    s.stop().unwrap();
    let max = s.measure(1, Measure::Max).unwrap();
    let min = s.measure(1, Measure::Min).unwrap();
    let wave = s.waveform(1);
    if was_running {
        s.start().unwrap();
    }
    let wave = wave.unwrap();
    let step = wave.range / yokogawa_dl::DIVISOR * 128.0; // one ADC step
    assert!(
        (wave.max() - max).abs() <= step / 2.0,
        "max {} vs scope {max}",
        wave.max()
    );
    assert!(
        (wave.min() - min).abs() <= step / 2.0,
        "min {} vs scope {min}",
        wave.min()
    );
    s.check().unwrap();
}

#[test]
#[ignore = "needs a scope on DL_PORT"]
fn capture_restores_the_run_state() {
    let mut s = open();
    let before = s.is_running().unwrap();
    s.capture(1).unwrap();
    assert_eq!(s.is_running().unwrap(), before);
}
