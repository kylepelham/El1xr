"""tools/dev_console.py (`dev.py live`): the request line and the parsing of the game's answer (no game)."""

import sys
from pathlib import Path

import pytest

TOOLS = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import dev_console


def test_the_request_line_marks_writes_and_refuses_injection():
    assert dev_console.request_line("peek  image 16", False) == "console peek image 16"
    assert dev_console.request_line("set VICTORY_X=1", True) == "console write set VICTORY_X=1"
    for bad in ["", "write set VICTORY_X=1", "counters\nexit"]:
        with pytest.raises(ValueError):
            dev_console.request_line(bad, bad.startswith("write"))


def test_a_multi_line_answer_comes_back_whole():
    text = ("serve: request live-1 console peek image 20 ok (000140000000  00 01\n"
            "000140000010  10 11)\nserve: request live-1 done\n")
    assert dev_console.parse_answer(text) == (True, ["000140000000  00 01", "000140000010  10 11"])
    one = "serve: request live-2 console get VICTORY_X ok (VICTORY_X=1 (launch 1, Live))\nserve: request live-2 done\n"
    assert dev_console.parse_answer(one) == (True, ["VICTORY_X=1 (launch 1, Live)"])
    refused = ("serve: request live-3 console write set VICTORY_X=1 failed (request r1 is measuring; a change now "
               "would be in its numbers)\nserve: request live-3 done\n")
    ok, lines = dev_console.parse_answer(refused)
    assert not ok and lines[0].startswith("request r1 is measuring")


def test_no_inbox_is_answered_without_waiting(tmp_path):
    ok, lines = dev_console.ask(tmp_path, "counters", False, wait_s=0.1)
    assert not ok and "has not run" in lines[0]


def test_dev_prints_non_ascii_lines_on_a_cp1252_console():
    import os
    import subprocess

    code = "import sys; sys.path.insert(0, r'%s'); import dev; dev._safe_streams(); print('\\u2191\\u2193 back \\u2715')" % TOOLS
    r = subprocess.run([sys.executable, "-c", code], capture_output=True, env={**os.environ, "PYTHONIOENCODING": "cp1252"})
    assert r.returncode == 0, r.stderr
    assert "\u2191".encode() in r.stdout
