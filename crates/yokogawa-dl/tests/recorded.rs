//! Conversations recorded from a real DL1640 (F1.12), replayed without one.
//!
//! The same checks run live while recording and again in the replay. The
//! replay fails if the library sends anything other than what was recorded,
//! so after a deliberate change to the commands, record again:
//!
//! `DL_PORT=/dev/ttyUSB0 cargo test -p yokogawa-dl --test recorded -- --ignored`
//!
//! Recording changes settings and restores them. It needs CH1 displayed, with
//! a trigger level CH1 does not reach, and leaves an error box on the scope
//! (ESC clears it), because one conversation is about a rejected query.
//! Recordings are public: the channel labels are in them.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Result, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use yokogawa_dl::{
    AcquireMode, Coupling, DIVISOR, Error, MATH1, MathOp, Measure, Scope, Span, Spectrum, Transfer,
    Waveform,
};

// ---- the conversations ----

fn settings<T: Read + Write>(s: &mut Scope<T>) {
    let reported = s.reported().unwrap();
    assert_eq!(reported.idn_model, "701630");
    assert_eq!(reported.firmware, "F1.12");
    assert!(s.displayed(1).unwrap());
    assert_eq!(s.coupling(1).unwrap(), Coupling::Dc);
    assert_eq!(s.bandwidth(1).unwrap(), None);
    assert_eq!(s.acquire_mode().unwrap(), AcquireMode::Normal);

    let saved = s.setup().unwrap();
    assert!(saved.groups.len() > 10, "{saved:?}");
    assert_eq!(saved.probe(1), Some(s.probe(1).unwrap()));
    assert_ne!(s.timebase().unwrap(), 5e-3);
    s.set_timebase(5e-3).unwrap();
    assert_eq!(s.timebase().unwrap(), 5e-3);
    assert_eq!(s.restore_setup(&saved).unwrap(), vec![]);
    assert_eq!(s.setup().unwrap(), saved);
}

/// Every way to download one frozen record agrees with the full one, and the
/// full one with the scope's own measurements.
fn transfers<T: Read + Write>(s: &mut Scope<T>) {
    assert!(s.is_running().unwrap());
    let wave = s.capture(1).unwrap();
    assert!(s.is_running().unwrap(), "capture restarts the scope");
    assert!(wave.volts.len() > 1000);
    s.stop().unwrap();

    let full = s.waveform(1).unwrap();
    let step = full.range / DIVISOR * 128.0;
    assert!(full.peak_to_peak() > 4.0 * step, "record a livelier signal");
    let max = s.measure(1, Measure::Max).unwrap();
    let min = s.measure(1, Measure::Min).unwrap();
    assert!((full.max() - max).abs() <= step / 2.0, "{max}");
    assert!((full.min() - min).abs() <= step / 2.0, "{min}");

    let mut read = |span, fast| {
        s.waveform_with(
            1,
            &Transfer {
                span,
                fast,
                back: 0,
            },
        )
        .unwrap()
    };
    let same_time = |a: f64, b: f64| assert!((a - b).abs() < full.dt / 100.0, "{a} {b}");

    let fast = read(Span::Full, true);
    let upper: Vec<i16> = full.raw.iter().map(|r| r >> 8 << 8).collect();
    assert_eq!(fast.raw, upper);
    same_time(fast.t0, full.t0);

    let (from, to) = (full.time(300), full.time(399));
    let part = read(Span::Time { from, to }, false);
    assert_eq!(part.raw, full.raw[300..400]);
    same_time(part.t0, from);
    same_time(part.time(99), to);

    let overview = |points, peaks| Span::Overview { points, peaks };
    let thin = read(overview(1000, false), false);
    let stride = full.raw.len() / thin.raw.len();
    assert!(stride > 1, "record a longer record");
    let every: Vec<i16> = full.raw.iter().step_by(stride).copied().collect();
    assert_eq!(thin.raw, every);
    same_time(thin.t0, full.t0);
    same_time(thin.time(500), full.time(500 * stride));

    let peaks = read(overview(1000, true), false);
    assert_eq!(peaks.raw.len(), thin.raw.len());
    let ends = |w: &[i16]| (*w.iter().min().unwrap(), *w.iter().max().unwrap());
    for (pair, stretch) in peaks.raw.chunks(2).zip(full.raw.chunks(2 * stride)) {
        assert_eq!(ends(pair), ends(stretch));
    }
    same_time(peaks.dt, thin.dt);

    // The overview must not leave the scope thinning.
    let again: Waveform = s.waveform(1).unwrap();
    assert_eq!(again, full);
    s.start().unwrap();
}

/// Older records are other records, and a math trace computes the same record
/// as the channel beside it. MATH1 is put back, also if it was off.
fn history_and_math<T: Read + Write>(s: &mut Scope<T>) {
    let op = s.query(":MATH1:OPERation?").unwrap();
    let shown = s.query(":MATH1:DISPlay?").unwrap();
    s.set_math(1, None).unwrap();
    s.stop().unwrap();
    let held = s.history().unwrap();
    assert!(held >= 2, "let it run longer before recording");
    let back = |back| Transfer {
        back,
        ..Transfer::default()
    };

    let newest = s.waveform(1).unwrap();
    let older = s.waveform_with(1, &back(1)).unwrap();
    assert_ne!(newest.raw, older.raw);
    let too_old = s.waveform_with(1, &back(held + 1));
    assert!(matches!(too_old, Err(Error::Argument(_))), "{too_old:?}");
    // Reading an older record must not leave it selected.
    assert_eq!(s.waveform(1).unwrap(), newest);

    let off = s.waveform(MATH1);
    assert!(matches!(off, Err(Error::Argument(_))), "{off:?}");
    s.set_math(1, MathOp::parse("1")).unwrap();
    assert_eq!(s.math(1).unwrap(), Some(MathOp::Through(1)));
    let close = |a: &Waveform, b: &Waveform| {
        let step = b.range / DIVISOR * 128.0;
        assert_eq!(a.volts.len(), b.volts.len());
        assert!((a.t0 - b.t0).abs() < b.dt / 100.0);
        for (a, b) in a.volts.iter().zip(&b.volts) {
            assert!((a - b).abs() < step / 2.0, "{a} {b}");
        }
    };
    close(&s.waveform(MATH1).unwrap(), &newest);
    close(&s.waveform_with(MATH1, &back(1)).unwrap(), &older);

    let not_a_spectrum = s.spectrum(1);
    assert!(matches!(not_a_spectrum, Err(Error::Argument(_))));
    s.set_math(1, MathOp::parse("fft1")).unwrap();
    assert!(matches!(s.waveform(MATH1), Err(Error::Argument(_))));
    let spectrum = s.spectrum(1).unwrap();
    assert_is_spectrum(&spectrum, &newest);

    s.set(&format!(":MATH1:OPERation {op};DISPlay {shown}"))
        .unwrap();
    s.start().unwrap();
}

/// Compares with our own transform at the frequencies the library reports, so
/// a wrong axis fails. Expects the scope's Hanning window and 1000 points.
fn assert_is_spectrum(spectrum: &Spectrum, wave: &Waveform) {
    use std::f64::consts::TAU;
    let points = 1000;
    let stride = wave.volts.len() / points;
    let ours: Vec<f64> = (0..spectrum.db.len())
        .map(|i| {
            let turns = i as f64 * spectrum.df * stride as f64 * wave.dt;
            let (mut re, mut im) = (0.0, 0.0);
            for (n, v) in wave.volts.iter().step_by(stride).take(points).enumerate() {
                let hanning = 0.5 - 0.5 * (TAU * n as f64 / points as f64).cos();
                re += v * hanning * (TAU * turns * n as f64).cos();
                im += v * hanning * (TAU * turns * n as f64).sin();
            }
            10.0 * (re * re + im * im + 1e-12).log10()
        })
        .collect();
    // Skip the bins at 0 Hz, where rounding dominates.
    let (a, b) = (&ours[2..], &spectrum.db[2..]);
    let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
    let (ma, mb) = (mean(a), mean(b));
    let product = |x: &[f64], mx: f64, y: &[f64], my: f64| -> f64 {
        x.iter().zip(y).map(|(x, y)| (x - mx) * (y - my)).sum()
    };
    let correlation =
        product(a, ma, b, mb) / (product(a, ma, a, ma) * product(b, mb, b, mb)).sqrt();
    assert!(correlation > 0.99, "{correlation}");
}

/// A single shot that waits 2 s is asked for with 0.1 s of patience. The next
/// questions must get their own answers.
fn late_reply<T: Read + Write>(s: &mut Scope<T>) {
    let mode = s.trigger_mode().unwrap();
    s.set_timeout(Duration::from_millis(100));
    let reply = s.query(":SSTart? 20");
    assert!(matches!(reply, Err(Error::Timeout(_))), "{reply:?}");
    s.set_timeout(Duration::from_secs(3));
    assert_eq!(s.identify().unwrap().model, "701630");
    s.set_trigger_mode(mode).unwrap();
    assert_eq!(s.trigger_mode().unwrap(), mode);
    s.check().unwrap();
}

fn rejected_query<T: Read + Write>(s: &mut Scope<T>) {
    s.set_timeout(Duration::from_millis(500));
    let reply = s.query(":BOGUS?");
    assert!(
        matches!(reply, Err(Error::Scope { code: 113, .. })),
        "{reply:?}"
    );
    assert_eq!(s.identify().unwrap().model, "701630");
    s.check().unwrap();
}

// ---- replay ----

fn file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/recordings/{name}.txt"))
}

/// `>` (sent) or `<` (received), and the bytes.
type Message = (char, Vec<u8>);

/// Answers as recorded, and panics on a command that was not recorded next.
struct Replay {
    /// Shared, so what is left over can be checked afterwards.
    expect: Rc<RefCell<VecDeque<Message>>>,
    input: Vec<u8>,
    out: VecDeque<u8>,
}

impl Write for Replay {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        self.input.extend_from_slice(buf);
        while let Some(i) = self.input.iter().position(|&b| b == b'\n') {
            let sent: Vec<u8> = self.input.drain(..=i).collect();
            let sent = String::from_utf8_lossy(&sent[..i]).to_string();
            let mut expect = self.expect.borrow_mut();
            match expect.pop_front() {
                Some(('>', line)) => assert_eq!(sent, String::from_utf8_lossy(&line)),
                other => panic!("sent {sent:?}, recording has {other:?}"),
            }
            if expect.front().is_some_and(|(way, _)| *way == '<') {
                self.out.extend(expect.pop_front().unwrap().1);
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

impl Read for Replay {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.out.is_empty() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.out.read(buf)
    }
}

fn unescape(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        out.push(match bytes.next().expect("escape") {
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'x' => {
                let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
                u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap()
            }
            other => other,
        });
    }
    out
}

fn replay(name: &str, conversation: fn(&mut Scope<Replay>)) {
    let text = std::fs::read_to_string(file(name)).unwrap();
    let expect: VecDeque<_> = text
        .lines()
        .map(|l| (l.chars().next().unwrap(), unescape(&l[2..])))
        .collect();
    let expect = Rc::new(RefCell::new(expect));
    let replay = Replay {
        expect: expect.clone(),
        input: Vec::new(),
        out: VecDeque::new(),
    };
    conversation(&mut Scope::new(replay).unwrap());
    assert!(expect.borrow().is_empty(), "not sent: {expect:?}");
}

#[test]
fn settings_replay() {
    replay("settings", settings);
}

#[test]
fn transfers_replay() {
    replay("transfers", transfers);
}

#[test]
fn history_and_math_replay() {
    replay("history_and_math", history_and_math);
}

#[test]
fn late_reply_replay() {
    replay("late_reply", late_reply);
}

#[test]
fn rejected_query_replay() {
    replay("rejected_query", rejected_query);
}

// ---- recording ----

type Port = Box<dyn yokogawa_dl::serialport::SerialPort>;

/// `> sent` and `< received` lines, escaped.
#[derive(Clone)]
struct Recorder {
    port: Rc<RefCell<Port>>,
    log: Rc<RefCell<Vec<Message>>>,
}

impl Recorder {
    fn note(&self, way: char, bytes: &[u8]) {
        let mut log = self.log.borrow_mut();
        match log.last_mut() {
            // One line per command, one per reply however it was split.
            Some((w, last)) if *w == way && (way == '<' || !last.ends_with(b"\n")) => {
                last.extend_from_slice(bytes)
            }
            _ => log.push((way, bytes.to_vec())),
        }
    }
}

impl Write for Recorder {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        let n = self.port.borrow_mut().write(buf)?;
        self.note('>', &buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> Result<()> {
        self.port.borrow_mut().flush()
    }
}

impl Read for Recorder {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = self.port.borrow_mut().read(buf)?;
        self.note('<', &buf[..n]);
        Ok(n)
    }
}

fn record(name: &str, conversation: fn(&mut Scope<Recorder>)) {
    let path = std::env::var("DL_PORT").expect("set DL_PORT to the scope's serial port");
    let port = yokogawa_dl::serialport::new(path, 57600)
        .timeout(Duration::from_millis(50))
        .open()
        .unwrap();
    let recorder = Recorder {
        port: Rc::new(RefCell::new(port)),
        log: Rc::default(),
    };
    conversation(&mut Scope::new(recorder.clone()).unwrap());
    let mut text = String::new();
    for (way, bytes) in recorder.log.borrow().iter() {
        let bytes = match way {
            '>' => bytes.strip_suffix(b"\n").unwrap(),
            _ => bytes,
        };
        text += &format!("{way} {}\n", bytes.escape_ascii());
    }
    std::fs::create_dir_all(file(name).parent().unwrap()).unwrap();
    std::fs::write(file(name), text).unwrap();
}

#[test]
#[ignore = "records from a scope on DL_PORT; leaves an error box on its screen"]
fn record_all() {
    let open = || Scope::open_serial(&std::env::var("DL_PORT").unwrap(), 57600).unwrap();
    let mut s = open();
    let saved = s.setup().unwrap();
    let was_running = s.is_running().unwrap();
    drop(s);
    let result = std::panic::catch_unwind(|| {
        record("settings", settings);
        record("late_reply", late_reply);
        // Enough gain to see the noise, so the samples are not all zero.
        let prepare = |timebase| {
            let mut s = open();
            let probe = s.probe(1).unwrap() as f64;
            s.set_vdiv(1, 0.005 * probe).unwrap();
            s.set_timebase(timebase).unwrap();
            s.start().unwrap();
            s.capture(1).unwrap();
            s
        };
        // A longer record live (10 points thinned to 1), a short one to keep.
        transfers(&mut prepare(1e-3));
        drop(prepare(1e-6));
        record("transfers", transfers);
        std::thread::sleep(Duration::from_secs(1)); // to fill the history
        record("history_and_math", history_and_math);
        record("rejected_query", rejected_query);
    });
    let mut s = open();
    assert_eq!(s.restore_setup(&saved).unwrap(), vec![]);
    if was_running {
        s.start().unwrap()
    } else {
        s.stop().unwrap()
    }
    assert_eq!(s.setup().unwrap(), saved);
    drop(s);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
