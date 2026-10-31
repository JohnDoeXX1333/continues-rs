#!/usr/bin/env python3
"""Drive the interactive picker in a pseudo-terminal: banner, tool filter, session list, target menu.

    python3 -I scripts/pty-smoke.py <binary> <cwd> <keys...>

Keys are sent one step at a time after the screen settles; names: ESC ENTER DOWN UP TAB CTRLC, or
literal text. Prints the final screen text (ANSI stripped) and the exit status. The picker is
cancelled before any launch, so nothing is resumed.
"""
import os, pty, re, select, sys, time

binary, cwd, *keys = sys.argv[1:]
KEYMAP = {"ESC": b"\x1b", "ENTER": b"\r", "DOWN": b"\x1b[B", "UP": b"\x1b[A", "TAB": b"\t", "CTRLC": b"\x03"}

pid, fd = pty.fork()
if pid != 0:
    import fcntl, struct, termios
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, int(os.environ.get("COLS", "130")), 0, 0))
if pid == 0:
    os.chdir(cwd)
    os.environ["TERM"] = "xterm-256color"
    os.environ.pop("CI", None)
    os.execv(binary, [binary])

out = b""

def pump(timeout):
    global out
    end = time.time() + timeout
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                return False
            if not data:
                return False
            out += data
    return True

pump(2.5)
for k in keys:
    os.write(fd, KEYMAP.get(k, k.encode()))
    if not pump(1.2):
        break
pump(1.0)
done, status = os.waitpid(pid, os.WNOHANG)
if done == 0:
    print("(still running; killed)")
    os.kill(pid, 9)
    _, status = os.waitpid(pid, 0)
text = (out if os.environ.get("RAW") else re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", out)).decode("utf-8", "replace")
print(text[-int(os.environ.get("TAIL", "3000")):])
print("exit status:", os.waitstatus_to_exitcode(status) if hasattr(os, "waitstatus_to_exitcode") else status)
