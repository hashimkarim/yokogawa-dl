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
