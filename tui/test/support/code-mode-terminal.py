import errno
import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time


def wait_for(fd, *markers):
    deadline = time.monotonic() + 20
    output = b""
    plain = ""
    while time.monotonic() < deadline:
        if not select.select([fd], [], [], deadline - time.monotonic())[0]:
            break
        try:
            chunk = os.read(fd, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            break
        if not chunk:
            break
        output = (output + chunk)[-262144:]
        plain = re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", output).decode(errors="replace")
        if all((marker(plain) if callable(marker) else marker in plain) for marker in markers):
            return plain
    missing = [marker for marker in markers if not (marker(plain) if callable(marker) else marker in plain)]
    relevant = [line[:220] for line in plain.splitlines()
                if re.search(r"Code Mode|startup|program|/expand|error|unavailable|replaced|changed|invalid", line, re.I)]
    raise AssertionError(f"Terminal did not show {missing!r}: {relevant[-30:]!r}")


def command(fd, text):
    os.write(fd, text.encode())
    wait_for(fd, lambda screen: any(line.startswith(" " + text + " ") for line in screen.splitlines()))
    os.write(fd, b"\r")


pid, terminal = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
try:
    fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", 220, 180, 0, 0))
    initial = wait_for(terminal, "Program calls verified.", "showing session ")
    assert "21. startup / startup_echo" not in initial, initial[-800:]
    command(terminal, "/expand all")
    expanded = wait_for(terminal, "/expand more ", "1. startup / startup_echo", "program-error")
    transcript = initial + expanded
    assert "program-finished" in transcript, transcript[-800:]
    assert "const target" in transcript, transcript[-800:]
    match = re.search(r"(\d+) more calls?\. /expand more ([\w.:-]+)", expanded)
    assert match, expanded
    shown = 21 - int(match[1])
    assert 1 <= shown <= 20, shown
    entries = re.findall(r"\b(\d+)\. startup / startup_echo", expanded[:match.start()])
    assert list(map(int, entries[-shown:])) == list(range(1, shown + 1)), entries
    assert "21. startup / startup_echo" not in expanded, expanded
    command(terminal, "/expand more " + match[2])
    wait_for(terminal, "21. startup / startup_echo")
finally:
    os.close(terminal)
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    os.waitpid(pid, 0)
