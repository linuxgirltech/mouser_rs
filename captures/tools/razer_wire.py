"""One Razer request over hidraw, the way the driver's exchange does it.

Shared by the write tests. Transaction id 0x1f (the Pro Click receiver
answers timeout to anything with bit 7 set). Busy is waited out against a
deadline, and the status is looked at before the CRC: the receiver sends
torn busy answers whose CRC is already the final one's.
"""
import fcntl
import time
from pathlib import Path

REPORT_LEN = 90
TID = 0x1F
NOSTORE = 0x00
VARSTORE = 0x01
TIMEOUT = 0.5
POLL = 0.001

OK = 0x02
BUSY = 0x01
STATUS = {0: "new", 1: "busy", 2: "ok", 3: "failure", 4: "timeout", 5: "not supported"}


class WireError(Exception):
    pass


class Answer:
    def __init__(self, raw):
        self.status = raw[0]
        self.tid = raw[1]
        self.size = raw[5]
        self.cls = raw[6]
        self.cmd = raw[7]
        self.args = bytes(raw[8 : 8 + min(raw[5], 80)])
        self.crc_ok = crc(raw) == raw[88]

    def status_name(self):
        return STATUS.get(self.status, hex(self.status))


def crc(report):
    c = 0
    for b in report[2:88]:
        c ^= b
    return c


def ioc(direction, typ, nr, size):
    return (direction << 30) | (size << 16) | (ord(typ) << 8) | nr


def build(cls, cmd, size, args):
    if len(args) > 80:
        raise WireError(f"{len(args)} arg bytes, at most 80")
    r = bytearray(REPORT_LEN)
    r[1] = TID
    r[5] = size
    r[6] = cls
    r[7] = cmd
    r[8 : 8 + len(args)] = args
    r[88] = crc(r)
    return r


def exchange(fd, cls, cmd, size, args=b""):
    """Send, wait out busy, return the answer whatever its status."""
    buf = bytearray(b"\x00") + build(cls, cmd, size, args)
    fcntl.ioctl(fd, ioc(3, "H", 0x06, len(buf)), buf)
    deadline = time.monotonic() + TIMEOUT
    while True:
        time.sleep(POLL)
        raw = bytearray(REPORT_LEN + 1)
        fcntl.ioctl(fd, ioc(3, "H", 0x07, len(raw)), raw)
        raw = raw[1:]
        if raw[0] != BUSY:
            return Answer(raw)
        if time.monotonic() > deadline:
            raise WireError(f"{cls:02x}/{cmd:02x} still busy after {TIMEOUT}s")


def need_ok(fd, what, cls, cmd, size, args=b""):
    """exchange, then the same checks as check_answer."""
    a = exchange(fd, cls, cmd, size, args)
    if (a.cls, a.cmd) != (cls, cmd):
        raise WireError(f"{what}: asked {cls:02x}/{cmd:02x}, answer echoes {a.cls:02x}/{a.cmd:02x}")
    if a.status != OK:
        raise WireError(f"{what}: {a.status_name()}")
    if not a.crc_ok:
        raise WireError(f"{what}: bad CRC")
    return a


def razer_node(node):
    """(product id, name) from sysfs; refuses anything not vendor 1532."""
    uevent = Path("/sys/class/hidraw") / Path(node).name / "device" / "uevent"
    fields = dict(
        line.split("=", 1) for line in uevent.read_text().splitlines() if "=" in line
    )
    # HID_ID=0003:00001532:000000C8
    _, vendor, product = fields["HID_ID"].split(":")
    if int(vendor, 16) != 0x1532:
        raise WireError(f"{node} is vendor {int(vendor, 16):04x}, not Razer")
    return int(product, 16), fields.get("HID_NAME", "?")
