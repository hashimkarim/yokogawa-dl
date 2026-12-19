"""Runs against a real scope: DL_PORT=/dev/ttyUSB0 pytest python/tests.
Needs a visible trace on CH1. Leaves the scope's run state as it found it."""
import math
import os

import pytest

import yokogawa_dl as dl

PORT = os.environ.get("DL_PORT")
pytestmark = pytest.mark.skipif(not PORT, reason="set DL_PORT to the scope's serial port")


@pytest.fixture
def scope():
    with dl.Scope(PORT, int(os.environ.get("DL_BAUD", "57600"))) as s:
        yield s


def test_identifies_as_yokogawa(scope):
    assert scope.identify()[0] == "YOKOGAWA"


def test_capture_restores_run_state_and_has_a_time_axis(scope):
    before = scope.running
    wave = scope.capture(1)
    assert scope.running == before
    assert len(wave) == len(wave.times()) > 0
    assert math.isclose(wave.times()[1] - wave.times()[0], wave.dt)


def test_rejected_command_raises_scope_error(scope):
    with pytest.raises(dl.ScopeError):
        scope.write(":BOGus 1")


def test_closed_scope_raises(scope):
    scope.close()
    with pytest.raises(dl.DlError):
        scope.identify()


def test_settings_round_trip_unchanged(scope):
    """Writing back what the scope reports leaves the setup as found."""
    for name in ("timebase", "trigger_mode", "trigger_source", "trigger_level",
                 "trigger_slope", "trigger_position", "record_length",
                 "acquire_mode", "high_resolution"):
        value = getattr(scope, name)
        setattr(scope, name, value)
        assert getattr(scope, name) == value, name
    for get, put in (("vdiv", "set_vdiv"), ("coupling", "set_coupling"),
                     ("probe", "set_probe"), ("offset", "set_offset"),
                     ("position", "set_position"), ("bandwidth", "set_bandwidth")):
        value = getattr(scope, get)(1)
        getattr(scope, put)(1, value)
        assert getattr(scope, get)(1) == value, get


def test_bad_keyword_is_a_value_error(scope):
    with pytest.raises(ValueError):
        scope.trigger_mode = "sometimes"


def test_capture_many_shares_one_time_axis(scope):
    waves = scope.capture_many([1, 2])
    csv = dl.to_csv_many(waves)
    assert csv.splitlines()[0] == "time_s,ch1_v,ch2_v"
    assert len(csv.splitlines()) == len(waves[0]) + 1


def test_capture_options(scope):
    before = scope.running
    scope.stop()
    full = scope.capture(1)
    a, b = full.times()[100], full.times()[199]
    assert scope.capture(1, start=a, stop=b).raw == full.raw[100:200]
    assert scope.capture(1, fast=True).raw == [r >> 8 << 8 for r in full.raw]
    assert len(scope.capture(1, overview=1000)) <= 1100
    with pytest.raises(ValueError):
        scope.capture(1, start=0.0, overview=1000)
    if before:
        scope.start()


def test_history_and_math(scope):
    before = scope.running
    op, shown = scope.query(":MATH1:OPERation?"), scope.query(":MATH1:DISPlay?")
    scope.stop()
    try:
        assert scope.history() > 0
        scope.set_math(1, "1")
        assert scope.math(1) == "1"
        step = scope.vdiv(1) / 24
        for back in (0, 1):
            assert (scope.capture(dl.MATH1, back=back).volts
                    == pytest.approx(scope.capture(1, back=back).volts, abs=step / 2))
        with pytest.raises(ValueError):
            scope.capture(1, back=100000)
        scope.set_math(1, "fft1")
        df, levels = scope.spectrum(1)
        assert df > 0 and len(levels) > 100
        with pytest.raises(ValueError):
            scope.capture(dl.MATH1)
    finally:
        scope.write(f":MATH1:OPERation {op};DISPlay {shown}")
        if before:
            scope.start()


def test_screenshot_is_png(scope):
    png = scope.screenshot()
    assert isinstance(png, bytes)
    assert png.startswith(b"\x89PNG\r\n\x1a\n")


def test_setup_round_trips(scope):
    before = scope.save_setup()
    assert scope.restore_setup(before) == []
    assert scope.save_setup() == before
