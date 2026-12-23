"""Read-only: GET stages (04/86) under tid 1f; check the CRC and echo of every busy answer."""
import fcntl, sys, time
N = 90
def ioc(d, t, nr, sz): return (d << 30) | (sz << 16) | (ord(t) << 8) | nr
r = bytearray(N); r[1] = 0x1f; r[5] = 0x26; r[6] = 0x04; r[7] = 0x86; r[8] = 0x01
c = 0
for b in r[2:88]: c ^= b
r[88] = c
busy = bad_crc = bad_echo = 0
samples, sizes = [], set()
with open(sys.argv[1], "rb+", buffering=0) as f:
    fd = f.fileno()
    for _ in range(int(sys.argv[2])):
        buf = bytearray(b"\x00") + r
        fcntl.ioctl(fd, ioc(3, "H", 6, len(buf)), buf)
        for _ in range(100):
            time.sleep(0.001)
            resp = bytearray(N + 1)
            n = fcntl.ioctl(fd, ioc(3, "H", 7, len(resp)), resp)
            sizes.add(n)
            resp = resp[1:]
            if resp[0] != 1:
                break
            busy += 1
            x = 0
            for b in resp[2:88]: x ^= b
            if x != resp[88]: bad_crc += 1
            if (resp[6], resp[7]) != (0x04, 0x86): bad_echo += 1
            if len(samples) < 2:
                samples.append(f"{bytes(resp[:10]).hex(' ')} … crc {resp[88]:02x} (calc {x:02x})")
        time.sleep(0.01)
print(f"busy answers {busy}: bad CRC {bad_crc}, wrong echo {bad_echo}; ioctl returned {sorted(sizes)}")
for s in samples: print("  busy:", s)
