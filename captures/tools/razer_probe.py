#!/usr/bin/env python3
"""Read-only probe of a Razer mouse over hidraw.

Every request here is a GET (command id has bit 7 set). Nothing is stored.
The serial is masked unless --show-serial: it names one physical unit.
Usage: uv run --no-project captures/tools/razer_probe.py /dev/hidrawN
"""
import argparse
import fcntl
import time

REPORT_LEN = 90


def ioc(direction, typ, nr, size):
    return (direction << 30) | (size << 16) | (ord(typ) << 8) | nr


def hidiocsfeature(n):
    return ioc(3, "H", 0x06, n)


def hidiocgfeature(n):
    return ioc(3, "H", 0x07, n)


def build(tid, cls, cmd, size, args=b""):
    r = bytearray(REPORT_LEN)
    r[1] = tid
    r[5] = size
    r[6] = cls
    r[7] = cmd
    r[8 : 8 + len(args)] = args
    crc = 0
    for b in r[2:88]:
        crc ^= b
    r[88] = crc
    return r


STATUS = {0: "new", 1: "busy", 2: "ok", 3: "failure", 4: "timeout", 5: "not supported"}


def query(fd, tid, cls, cmd, size, args=b""):
    req = build(tid, cls, cmd, size, args)
    buf = bytearray(b"\x00") + req  # report id 0
    fcntl.ioctl(fd, hidiocsfeature(len(buf)), buf)
    for _ in range(10):
        time.sleep(0.001)
        resp = bytearray(REPORT_LEN + 1)
        fcntl.ioctl(fd, hidiocgfeature(len(resp)), resp)
        resp = resp[1:]
        if resp[0] != 1:  # not busy
            break
    crc = 0
    for b in resp[2:88]:
        crc ^= b
    return resp, crc == resp[88]


QUERIES = [
    # name, tid, class, cmd, size, args
    ("firmware", 0xFF, 0x00, 0x81, 0x02, b""),
    ("serial", 0xFF, 0x00, 0x82, 0x16, b""),
    ("device mode", 0xFF, 0x00, 0x84, 0x02, b""),
    ("poll rate", 0xFF, 0x00, 0x85, 0x01, b""),
    ("dpi xy (live)", 0xFF, 0x04, 0x85, 0x07, b"\x00"),
    ("dpi xy (stored)", 0xFF, 0x04, 0x85, 0x07, b"\x01"),
    ("dpi stages", 0xFF, 0x04, 0x86, 0x26, b"\x01"),
    ("logo brightness (ext)", 0x3F, 0x0F, 0x84, 0x03, b"\x01\x04"),
    ("logo effect (ext)", 0x3F, 0x0F, 0x82, 0x0C, b"\x01\x04"),
    ("logo brightness (std)", 0xFF, 0x03, 0x83, 0x03, b"\x01\x04"),
    ("profile count", 0xFF, 0x05, 0x8A, 0x00, b""),
    # LED ids: 00 the whole matrix, 01 wheel. Not every mouse has them.
    ("wheel brightness (ext)", 0x3F, 0x0F, 0x84, 0x03, b"\x01\x01"),
    ("wheel effect (ext)", 0x3F, 0x0F, 0x82, 0x0C, b"\x01\x01"),
    ("matrix brightness (ext)", 0x3F, 0x0F, 0x84, 0x03, b"\x01\x00"),
    ("matrix effect (ext)", 0x3F, 0x0F, 0x82, 0x0C, b"\x01\x00"),
    ("scroll mode", 0xFF, 0x02, 0x94, 0x02, b"\x01"),
    ("scroll acceleration", 0xFF, 0x02, 0x96, 0x02, b"\x01"),
    ("scroll smart reel", 0xFF, 0x02, 0x97, 0x02, b"\x01"),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("node", help="/dev/hidrawN, the config interface")
    parser.add_argument("--show-serial", action="store_true")
    parser.add_argument(
        "--tid",
        type=lambda s: int(s, 16),
        help="send every query with this transaction id (hex) instead of each row's own",
    )
    opts = parser.parse_args()
    show_serial = opts.show_serial
    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        for name, tid, cls, cmd, size, args in QUERIES:
            if opts.tid is not None:
                tid = opts.tid
            try:
                resp, crc_ok = query(fd, tid, cls, cmd, size, args)
            except OSError as e:
                print(f"{name:24} ioctl error: {e}")
                continue
            status = STATUS.get(resp[0], hex(resp[0]))
            n = min(resp[5], 80)
            payload = resp[8 : 8 + n]
            if name == "serial" and not show_serial:
                text = payload.rstrip(b"\x00")
                payload = b"X" * len(text) + payload[len(text) :]
            data = payload.hex(" ")
            echo = f"{resp[6]:02x}/{resp[7]:02x}"
            print(f"{name:24} {status:14} tid={resp[1]:02x} cmd={echo} crc={'ok' if crc_ok else 'BAD'} len={resp[5]:2} [{data}]")
            time.sleep(0.01)


if __name__ == "__main__":
    main()
