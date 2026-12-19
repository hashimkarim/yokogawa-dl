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

/// Every typed setter accepts the value its getter reports, and the value
/// reads back unchanged. Writing back what is there leaves the setup as found.
#[test]
#[ignore = "needs a scope on DL_PORT"]
fn setters_round_trip_the_current_setup() {
    let mut s = open();
    let tdiv = s.timebase().unwrap();
    s.set_timebase(tdiv).unwrap();
    assert_eq!(s.timebase().unwrap(), tdiv);

    let vdiv = s.vdiv(1).unwrap();
    s.set_vdiv(1, vdiv).unwrap();
    assert_eq!(s.vdiv(1).unwrap(), vdiv);

    let coupling = s.coupling(1).unwrap();
    s.set_coupling(1, coupling).unwrap();
    let probe = s.probe(1).unwrap();
    s.set_probe(1, probe).unwrap();
    let offset = s.offset(1).unwrap();
    s.set_offset(1, offset).unwrap();
    let position = s.position(1).unwrap();
    s.set_position(1, position).unwrap();
    let bw = s.bandwidth(1).unwrap();
    s.set_bandwidth(1, bw).unwrap();
    assert_eq!(s.bandwidth(1).unwrap(), bw);

    let mode = s.trigger_mode().unwrap();
    s.set_trigger_mode(mode).unwrap();
    let source = s.trigger_source().unwrap();
    s.set_trigger_source(source).unwrap();
    let level = s.trigger_level().unwrap();
    s.set_trigger_level(level).unwrap();
    assert_eq!(s.trigger_level().unwrap(), level);
    let slope = s.trigger_slope().unwrap();
    s.set_trigger_slope(slope).unwrap();
    let pos = s.trigger_position().unwrap();
    s.set_trigger_position(pos).unwrap();

    let rlen = s.record_length().unwrap();
    s.set_record_length(rlen).unwrap();
    assert_eq!(s.record_length().unwrap(), rlen);
    let acq = s.acquire_mode().unwrap();
    s.set_acquire_mode(acq).unwrap();
    let hires = s.high_resolution().unwrap();
    s.set_high_resolution(hires).unwrap();
    s.check().unwrap();
    eprintln!(
        "tdiv {tdiv} vdiv {vdiv} {coupling:?} probe {probe} offset {offset} pos {position} bw {bw:?} \
               trig {mode:?} {source:?} {level} V {slope:?} at {pos}% rlen {rlen} {acq:?} hires {hires}"
    );
}

/// With the trigger level far above the signal, a single shot waits out its
/// timeout and reports no trigger. Restores trigger mode and run state.
#[test]
#[ignore = "needs a scope on DL_PORT whose trigger level is above the CH1 signal"]
fn single_without_a_trigger_reports_false() {
    let mut s = open();
    let mode = s.trigger_mode().unwrap();
    let was_running = s.is_running().unwrap();
    let started = std::time::Instant::now();
    let triggered = s.single(std::time::Duration::from_millis(1000));
    let waited = started.elapsed();
    s.stop().unwrap();
    s.set_trigger_mode(mode).unwrap();
    if was_running {
        s.start().unwrap();
    }
    assert!(!triggered.unwrap());
    assert!(
        waited >= std::time::Duration::from_millis(900),
        "returned after {waited:?}"
    );
    assert_eq!(s.trigger_mode().unwrap(), mode);
}

/// A settings write clears the record; a capture straight after one must
/// still return data (it re-runs the scope until a record exists).
#[test]
#[ignore = "needs a running scope on DL_PORT"]
fn capture_right_after_a_settings_write_returns_data() {
    let mut s = open();
    let rlen = s.record_length().unwrap();
    s.set_record_length(rlen).unwrap();
    let waves = s.capture_many(&[1, 2]).unwrap();
    assert!(waves.iter().all(|w| !w.volts.is_empty()));
    assert_eq!(waves[0].volts.len(), waves[1].volts.len());
}

/// Changes settings that interact (probe rescales V/div; counts need a
/// stopped scope), restores, and expects the saved setup back, from both run
/// states. Leaves the setup and run state as they were.
#[test]
#[ignore = "needs a scope on DL_PORT"]
fn setup_restore_undoes_changes_running_and_stopped() {
    use yokogawa_dl::{AcquireMode, TriggerMode};
    let mut s = open();
    let was_running = s.is_running().unwrap();
    let saved = s.setup().unwrap();
    assert!(saved.groups.len() > 10, "{saved:?}");
    for running in [true, false] {
        let probe = if s.probe(1).unwrap() == 10 { 100 } else { 10 };
        let tdiv = s.timebase().unwrap();
        s.set_timebase(if tdiv < 1e-3 { tdiv * 2.0 } else { tdiv / 2.0 })
            .unwrap();
        s.set_probe(1, probe).unwrap();
        let vdiv = s.vdiv(1).unwrap();
        s.set_vdiv(1, vdiv / 2.0).unwrap();
        let level = s.trigger_level().unwrap();
        s.set_trigger_level(if level == 0.0 { vdiv } else { level / 2.0 })
            .unwrap();
        let rlen = s.record_length().unwrap();
        s.set_record_length(if rlen == 1000 { 10_000 } else { 1000 })
            .unwrap();
        let mode = s.acquire_mode().unwrap();
        s.set_acquire_mode(if mode == AcquireMode::Average {
            AcquireMode::Normal
        } else {
            AcquireMode::Average
        })
        .unwrap();
        let shown = s.displayed(2).unwrap();
        s.set_displayed(2, !shown).unwrap();
        let tmode = s.trigger_mode().unwrap();
        s.set_trigger_mode(if tmode == TriggerMode::Normal {
            TriggerMode::Auto
        } else {
            TriggerMode::Normal
        })
        .unwrap();
        assert_ne!(s.setup().unwrap(), saved);
        // Set the run state last: writing the trigger mode starts acquisition.
        if running {
            s.start().unwrap()
        } else {
            s.stop().unwrap()
        }

        assert_eq!(
            s.restore_setup(&saved).unwrap(),
            vec![],
            "running {running}"
        );
        assert_eq!(s.setup().unwrap(), saved, "running {running}");
        assert_eq!(s.is_running().unwrap(), running);
    }
    if was_running {
        s.start().unwrap()
    }
}

#[test]
#[ignore = "needs a scope on DL_PORT"]
fn screenshot_is_a_png_and_keeps_the_image_settings() {
    let mut s = open();
    let was_running = s.is_running().unwrap();
    let settings = s.query(":IMAGe?").unwrap();
    let png = s.screenshot().unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{} bytes", png.len());
    assert_eq!(s.query(":IMAGe?").unwrap(), settings);
    assert_eq!(s.is_running().unwrap(), was_running);
}

/// A capture with setup reads samples, screen, setup and identity in one stop,
/// matches what the scope reports now, and puts the run state back.
#[test]
#[ignore = "needs a scope on DL_PORT"]
fn capture_with_setup_reads_everything_and_keeps_the_run_state() {
    let mut s = open();
    let was_running = s.is_running().unwrap();
    let cap = s.capture_with_setup(&[1], true).unwrap();
    assert_eq!(s.is_running().unwrap(), was_running);
    assert_eq!(cap.waves.len(), 1);
    assert_eq!(
        cap.waves[0].raw.len() as f64,
        s.query_f64(":WAVeform:LENGth?").unwrap()
    );
    let png = cap.screenshot.unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "{} bytes", png.len());
    assert_eq!(cap.setup, s.setup().unwrap());
    assert_eq!(cap.reported, s.reported().unwrap());
    s.check().unwrap();
}
