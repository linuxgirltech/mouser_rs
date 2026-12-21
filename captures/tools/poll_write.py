"""Write the poll byte (00/05), then read it back (00/85). Usage: poll_write.py /dev/hidrawN BYTE(hex)"""
import fcntl, sys, time
N = 90
ST = {0: "new", 1: "busy", 2: "ok", 3: "failure", 4: "timeout", 5: "not supported"}
def ioc(d, t, nr, sz): return (d << 30) | (sz << 16) | (ord(t) << 8) | nr
def build(cls, cmd, size, args):
    r = bytearray(N); r[1] = 0xff; r[5] = size; r[6] = cls; r[7] = cmd
    r[8:8 + len(args)] = args
    c = 0
    for b in r[2:88]: c ^= b
    r[88] = c
    return r
def query(fd, cls, cmd, size, args=b""):
    buf = bytearray(b"\x00") + build(cls, cmd, size, args)
    fcntl.ioctl(fd, ioc(3, "H", 6, len(buf)), buf)
    for _ in range(10):
        time.sleep(0.001)
        resp = bytearray(N + 1)
        fcntl.ioctl(fd, ioc(3, "H", 7, len(resp)), resp)
        resp = resp[1:]
        if resp[0] != 1: break
    return resp
def show(name, r):
    print(f"{name:10} {ST.get(r[0], hex(r[0])):14} cmd={r[6]:02x}/{r[7]:02x} len={r[5]} [{r[8:8+r[5]].hex(' ')}]")
byte = int(sys.argv[2], 16)
assert byte in (0x01, 0x02, 0x04, 0x08), "only the four known-pattern bytes"
with open(sys.argv[1], "rb+", buffering=0) as f:
    fd = f.fileno()
    show("before", query(fd, 0x00, 0x85, 0x01))
    show(f"set {byte:02x}", query(fd, 0x00, 0x05, 0x01, bytes([byte])))
    time.sleep(0.05)
    show("after", query(fd, 0x00, 0x85, 0x01))
