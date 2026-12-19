use super::*;
use std::collections::VecDeque;

/// A fake scope: replies to known queries from a script and records what was sent.
struct Fake {
    sent: Vec<u8>,
    replies: Vec<(&'static str, Vec<u8>)>,
    out: VecDeque<u8>,
}

impl Fake {
    fn new(replies: Vec<(&'static str, Vec<u8>)>) -> Fake {
        Fake {
            sent: Vec::new(),
            replies,
            out: VecDeque::new(),
        }
    }
}

impl Write for Fake {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.sent.extend_from_slice(buf);
        while let Some(i) = self.sent.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.sent.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line[..line.len() - 1]).to_string();
            if let Some((_, reply)) = self.replies.iter().find(|(q, _)| *q == line) {
                self.out.extend(reply.iter().copied());
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Fake {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.out.is_empty() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let n = buf.len().min(self.out.len());
        for b in buf.iter_mut().take(n) {
            *b = self.out.pop_front().unwrap();
        }
        Ok(n)
    }
}

fn scope(replies: Vec<(&'static str, Vec<u8>)>) -> Scope<Fake> {
    let mut s = Scope::new(Fake::new(replies)).unwrap();
    s.set_timeout(Duration::from_millis(100));
    s
}

#[test]
fn identify_parses_the_real_dl1640_reply() {
    let mut s = scope(vec![("*IDN?", b"YOKOGAWA,701630,0,F1.12\n".to_vec())]);
    let id = s.identify().unwrap();
    assert_eq!(id.model, "701630");
    assert_eq!(id.firmware, "F1.12");
}

#[test]
fn scope_errors_surface_after_a_rejected_setting() {
    let mut s = scope(vec![(
        ":STATus:ERRor?",
        b"108,\"Parameter not allowed.\"\n".to_vec(),
    )]);
    // The fake keeps answering 108, so check() would loop; next_error is the unit under test.
    assert_eq!(
        s.next_error().unwrap(),
        Some((108, "Parameter not allowed.".into()))
    );
}

#[test]
fn empty_error_queue_is_none() {
    let mut s = scope(vec![(":STATus:ERRor?", b"0,\"No error\"\n".to_vec())]);
    assert_eq!(s.next_error().unwrap(), None);
    s.check().unwrap();
}

#[test]
fn nan_measurement_is_nan_not_an_error() {
    let mut s = scope(vec![(":MEASure:CHANnel1:FREQ:VALue?", b"NAN\n".to_vec())]);
    assert!(s.measure(1, Measure::Frequency).unwrap().is_nan());
}

#[test]
fn block_reply_is_unwrapped() {
    let mut s = scope(vec![(":WAVeform:SEND?", b"#14\x01\x00\xff\xff\n".to_vec())]);
    assert_eq!(
        s.query_block(":WAVeform:SEND?").unwrap(),
        vec![1, 0, 0xff, 0xff]
    );
}

#[test]
fn silence_is_a_timeout() {
    let mut s = scope(vec![]);
    assert!(matches!(s.query("*IDN?"), Err(Error::Timeout(_))));
}

#[test]
fn commands_with_line_breaks_are_refused() {
    let mut s = scope(vec![]);
    assert!(matches!(s.write("*RST\n:STOP"), Err(Error::Argument(_))));
}

#[test]
fn measure_names_parse() {
    assert_eq!(Measure::parse("pp"), Some(Measure::PeakToPeak));
    assert_eq!(Measure::parse("PTOP"), Some(Measure::PeakToPeak));
    assert_eq!(Measure::parse("freq"), Some(Measure::Frequency));
    assert_eq!(Measure::parse("bogus"), None);
}

#[test]
fn waveform_scaling_and_time_axis() {
    let w = Waveform::from_raw(1, &[0, 3072, -3072], 2.0, 0.5, 1e6, 1.0);
    assert_eq!(w.volts, vec![0.5, 2.5, -1.5]);
    assert_eq!(w.time(1), 0.0);
    assert_eq!(w.peak_to_peak(), 4.0);
}

#[test]
fn keyword_replies_parse_in_short_and_long_form() {
    assert_eq!(TriggerMode::parse("AUTO"), Some(TriggerMode::Auto));
    assert_eq!(TriggerMode::parse("single"), Some(TriggerMode::Single));
    assert_eq!(Coupling::parse("DC"), Some(Coupling::Dc));
    assert_eq!(AcquireMode::parse("NORM"), Some(AcquireMode::Normal));
    assert_eq!(TriggerSource::parse("1"), Some(TriggerSource::Channel(1)));
    assert_eq!(TriggerSource::parse("5"), None);
    assert_eq!(TriggerSource::parse("ext"), Some(TriggerSource::External));
}

#[test]
fn single_reports_triggered_and_restores_the_timeout() {
    let mut s = scope(vec![(":SSTart? 20", b"0\n".to_vec())]);
    assert!(s.single(Duration::from_secs(2)).unwrap());
    assert_eq!(s.timeout, Duration::from_millis(100));
}

#[test]
fn multi_channel_csv_needs_one_shared_time_axis() {
    let a = Waveform::from_raw(1, &[0, 3072], 1.0, 0.0, 1e6, 0.0);
    let b = Waveform::from_raw(2, &[3072, 0], 1.0, 0.0, 1e6, 0.0);
    let csv = to_csv_many(&[a.clone(), b]).unwrap();
    assert_eq!(csv.lines().next(), Some("time_s,ch1_v,ch2_v"));
    assert_eq!(csv.lines().count(), 3);
    let c = Waveform::from_raw(3, &[0], 1.0, 0.0, 1e6, 0.0);
    assert!(to_csv_many(&[a, c]).is_none());
}

#[test]
fn setup_splits_into_absolute_groups_and_fixes_the_trigger_source() {
    let s = Setup::parse(
        ":ACQ:RLEN 10000;MODE NORM;:CHAN:LAB \"a;:b\";:TRIG:SOUR 1;LEV 2.0E+00;:TRIG:SOUR:CHAN2:LEV 0.0E+00\n",
    );
    assert_eq!(
        s.groups,
        vec![
            ":ACQ:RLEN 10000;MODE NORM",
            ":CHAN:LAB \"a;:b\"",
            ":TRIG:SIMP:SOUR 1;LEV 2.0E+00",
            ":TRIG:SOUR:CHAN2:LEV 0.0E+00",
        ]
    );
    assert_eq!(Setup::parse(&s.to_text()), s);
}

/// The probe rescales V/div, so it must be replayed before VDIV.
#[test]
fn setup_replays_a_channel_probe_before_its_vdiv() {
    let s = Setup::parse(":CHAN2:DISP 1;VDIV 50.0E+00;LAB \"x;PROB 1\";PROB 100;UNIT \"\"\n");
    assert_eq!(
        s.groups,
        vec![":CHAN2:PROB 100;DISP 1;VDIV 50.0E+00;LAB \"x;PROB 1\";UNIT \"\""]
    );
}

#[test]
fn device_profiles_round_trip_through_toml() {
    let path = std::env::temp_dir().join(format!("dl-devices-{}.toml", std::process::id()));
    let mut devices = Devices::default();
    let mut bench = Device::new("/dev/ttyUSB0", 57600);
    bench.model = Some("701610".into());
    bench.suffix = Some("-XX-X-X1/Z".into());
    devices.devices.insert("bench".into(), bench);
    devices.save(&path).unwrap();
    let loaded = Devices::load(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(loaded, devices);
    assert_eq!(loaded.get("bench").unwrap().product(), Some("DL1640"));
    let err = loaded.get("lab").unwrap_err().to_string();
    assert!(err.contains("bench"), "{err}");
}

#[test]
fn a_missing_profile_file_is_empty() {
    let path = std::env::temp_dir().join("dl-devices-does-not-exist.toml");
    assert_eq!(Devices::load(&path).unwrap(), Devices::default());
}

#[test]
fn drift_reports_changed_and_unrecorded_fields() {
    let reported = Reported {
        idn_model: "701630".into(),
        firmware: "F1.12".into(),
        options: "CH100kW,FLOPPY".into(),
    };
    let mut device = Device::new("/dev/ttyUSB0", 57600);
    assert_eq!(reported.drift(&device).len(), 3);
    reported.record(&mut device);
    assert_eq!(reported.drift(&device), vec![]);
    device.firmware = Some("F1.10".into());
    assert_eq!(
        reported.drift(&device),
        vec![Drift {
            field: "firmware",
            recorded: Some("F1.10".into()),
            reported: "F1.12".into()
        }]
    );
}

#[test]
fn a_silent_link_is_still_a_timeout() {
    let mut s = scope(vec![]);
    assert!(matches!(s.query("*IDN?"), Err(Error::Timeout(_))));
}

/// A fake with the DL1640's timing: one reply can be slow, rejected queries
/// stay silent and queue an error, and a message that arrives during a reply
/// interrupts it (error 410).
struct Slow {
    /// The query answered late, how late, and its reply.
    slow: (&'static str, Duration, Vec<u8>),
    /// How a late reply ends when the next message interrupts it: cut after
    /// this many bytes with no line ending, or (`None`) still sent whole.
    cut: Option<usize>,
    due: Option<(Instant, Vec<u8>)>,
    errors: VecDeque<&'static str>,
    headers: bool,
    input: Vec<u8>,
    out: VecDeque<u8>,
}

impl Slow {
    fn scope(query: &'static str, late: u64, reply: &[u8], cut: Option<usize>) -> Scope<Slow> {
        let mut s = Scope::new(Slow {
            slow: (query, Duration::from_millis(late), reply.to_vec()),
            cut,
            due: None,
            errors: VecDeque::new(),
            headers: false,
            input: Vec::new(),
            out: VecDeque::new(),
        })
        .unwrap();
        s.set_timeout(Duration::from_millis(100));
        s
    }

    fn deliver(&mut self) {
        if self
            .due
            .as_ref()
            .is_some_and(|(at, _)| *at <= Instant::now())
        {
            self.out.extend(self.due.take().unwrap().1);
        }
    }

    fn message(&mut self, line: &str) {
        self.deliver();
        if let (Some(n), Some((_, reply))) = (self.cut, &self.due) {
            self.out.extend(&reply[..n]);
            self.due = None;
            self.errors.push_back("410,\"Query INTERRUPTED;\"");
        }
        if line == self.slow.0 {
            self.due = Some((Instant::now() + self.slow.1, self.slow.2.clone()));
            return;
        }
        let mut answers = Vec::new();
        for part in line.split(';') {
            match part.trim_start_matches(":COMMunicate:") {
                "HEADer ON" => self.headers = true,
                "HEADer OFF" => self.headers = false,
                "HEADer?" if self.headers => answers.push(":COMM:HEAD 1"),
                "HEADer?" => answers.push("0"),
                ":STATus:ERRor?" => {
                    answers.push(self.errors.pop_front().unwrap_or("0,\"No error\""))
                }
                ":TIMebase:TDIV?" => answers.push("1.0E-03"),
                "*IDN?" => answers.push("YOKOGAWA,701630,0,F1.12"),
                ":BOGUS?" => self.errors.push_back("113,\"Undefined header;:BOGUS?\""),
                _ => {}
            }
        }
        if !answers.is_empty() {
            let text = answers.join(";") + "\n";
            match &mut self.due {
                Some((_, reply)) => reply.extend(text.bytes()),
                None => self.out.extend(text.bytes()),
            }
        }
    }
}

impl Write for Slow {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.input.extend_from_slice(buf);
        while let Some(i) = self.input.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.input.drain(..=i).collect();
            self.message(String::from_utf8_lossy(&line[..i]).trim());
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Slow {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.deliver();
        if self.out.is_empty() {
            std::thread::sleep(Duration::from_millis(2));
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let n = buf.len().min(self.out.len());
        for b in buf.iter_mut().take(n) {
            *b = self.out.pop_front().unwrap();
        }
        Ok(n)
    }
}

/// After the slow reply, every answer must belong to its own question.
fn assert_in_step(s: &mut Scope<Slow>) {
    for _ in 0..10 {
        match s.query(":TIMebase:TDIV?") {
            Err(Error::Timeout(_)) => continue, // the scope is still busy
            other => {
                assert_eq!(other.unwrap(), "1.0E-03");
                assert_eq!(s.query("*IDN?").unwrap(), "YOKOGAWA,701630,0,F1.12");
                assert_eq!(s.query(":TIMebase:TDIV?").unwrap(), "1.0E-03");
                assert_eq!(s.next_error().unwrap(), None);
                return;
            }
        }
    }
    panic!("never got back in step");
}

/// Late while the library is still asking about errors (150 ms), and later
/// than that (350 ms), on a link that cuts the old reply and one that does not.
#[test]
fn a_late_reply_is_never_taken_for_the_next_one() {
    for late in [150, 350] {
        for cut in [None, Some(0), Some(6)] {
            let mut s = Slow::scope(":CHANnel1:VDIV?", late, b"5.0E-01\n", cut);
            let first = s.query(":CHANnel1:VDIV?");
            assert!(matches!(first, Err(Error::Timeout(_))), "{first:?}");
            assert_in_step(&mut s);
        }
    }
}

/// The block's bytes contain line feeds, and look like an answer.
#[test]
fn the_rest_of_a_late_block_is_thrown_away() {
    let block = b"#216ab\n0;0\n0\n0;0,\"\n;0\n";
    for cut in [None, Some(0), Some(9)] {
        let mut s = Slow::scope(":WAVeform:SEND?", 150, block, cut);
        let first = s.query_block(":WAVeform:SEND?");
        assert!(matches!(first, Err(Error::Timeout(_))), "{first:?}");
        assert_in_step(&mut s);
    }
}

/// The scope stays silent on a query it rejects; the queued error explains
/// the silence better than a timeout does.
#[test]
fn a_rejected_query_reports_the_scope_error_not_a_timeout() {
    let mut s = Slow::scope("", 0, b"", None);
    for reply in [
        s.query(":BOGUS?").map(|_| ()),
        s.query_block(":BOGUS?").map(|_| ()),
    ] {
        assert!(
            matches!(reply, Err(Error::Scope { code: 113, .. })),
            "{reply:?}"
        );
    }
    assert_in_step(&mut s);
}

/// `*LRN?` is asked with headers on; a timeout there must not leave them on.
#[test]
fn a_late_setup_leaves_the_headers_off() {
    let mut s = Slow::scope("*LRN?", 150, b":ACQ:RLEN 1000\n", Some(5));
    assert!(matches!(s.setup(), Err(Error::Timeout(_))));
    assert_in_step(&mut s);
}

#[test]
fn a_bad_transfer_is_an_argument_error_not_a_timeout() {
    let mut s = scope(vec![]);
    for span in [
        Span::Time { from: 1.0, to: 0.0 },
        Span::Time {
            from: f64::NAN,
            to: 0.0,
        },
        Span::Overview {
            points: 10,
            peaks: true,
        },
    ] {
        let t = Transfer {
            span,
            ..Transfer::default()
        };
        assert!(matches!(
            s.capture_many_with(&[1], &t),
            Err(Error::Argument(_))
        ));
    }
}

#[test]
fn math_reads_back_what_it_writes() {
    for (text, reply) in [
        ("1+2", "PLUS,1,2"),
        ("1-2", "MIN,1,2"),
        ("1*2", "MULT,1,2"),
        ("1", "THR,1"),
        ("fft1", "PS,1"),
    ] {
        let op = MathOp::parse(text).unwrap();
        assert_eq!(op.to_string(), text);
        let mut s = scope(vec![
            (":MATH1:DISPlay?", b"1\n".to_vec()),
            (":MATH1:OPERation?", format!("{reply}\n").into_bytes()),
        ]);
        assert_eq!(s.math(1).unwrap(), Some(op));
    }
    for bad in ["", "1+", "5", "1-9", "fft", "1/2", "off"] {
        assert_eq!(MathOp::parse(bad), None, "{bad}");
    }
}

/// Sent anyway, these would leave an error box on the scope.
#[test]
fn math_refuses_channels_the_trace_cannot_take() {
    let mut s = scope(vec![]);
    let sum = MathOp::parse("1+2");
    assert!(matches!(s.set_math(2, sum), Err(Error::Argument(_))));
    assert!(matches!(s.set_math(3, sum), Err(Error::Argument(_))));
}

#[test]
fn traces_have_names_for_people_and_files() {
    for (trace, name) in [(1, "ch1"), (4, "ch4"), (MATH1, "math1"), (MATH2, "math2")] {
        assert_eq!(trace_name(trace), name);
        assert_eq!(parse_trace(&name.to_uppercase()), Some(trace));
    }
    assert_eq!(parse_trace("2"), Some(2));
    assert_eq!(parse_trace("5"), None, "not a channel");
    let wave = |t| Waveform::from_raw(t, &[0], 1.0, 0.0, 1e6, 0.0);
    let csv = to_csv_many(&[wave(1), wave(MATH1)]).unwrap();
    assert_eq!(csv.lines().next(), Some("time_s,ch1_v,math1"));
}
