#!/usr/bin/env python3
"""Does a Razer mouse take the LED writes commit sends (0F/02, 0F/04)?

WRITES TO FLASH. Same bytes as set_effect and set_brightness, VARSTORE.
Each step writes, reads back the effect and brightness, says whether they
are what was written, then holds so you can look at the mouse. The original
effect and brightness go back at the end whatever happened: the effect as
the exact bytes read, falling back to the decoded mode if the mouse won't
take those. Exits non-zero if anything didn't come back.

LED ids: DeathAdder Essential 04, Pro Click V2 Vertical 0a.
Usage: uv run --no-project razer_led_commit_test.py /dev/hidrawN LED [--hold S]
"""
import argparse
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from razer_wire import VARSTORE, WireError, exchange, need_ok, razer_node  # noqa: E402

EFFECT_SIZE = 0x0C
PLAIN_SIZE = 0x06
COLOR_SIZE = 0x09
BRIGHTNESS_SIZE = 0x03
NONE, STATIC, BREATHING, SPECTRUM = 0x00, 0x01, 0x02, 0x03
NAMES = {NONE: "off", STATIC: "static", BREATHING: "breathing", SPECTRUM: "spectrum"}


def effect_args(led, effect, rgb=(0, 0, 0)):
    """(size, args) exactly as set_effect builds them."""
    if effect in (NONE, SPECTRUM):
        return PLAIN_SIZE, bytes([VARSTORE, led, effect])
    lead = 0x00 if effect == STATIC else 0x01  # breathing: 01, one colour
    return COLOR_SIZE, bytes([VARSTORE, led, effect, lead, 0x00, 0x01, *rgb])


def read_effect(fd, led):
    return need_ok(fd, "effect read", 0x0F, 0x82, EFFECT_SIZE, bytes([VARSTORE, led])).args


def read_brightness(fd, led):
    return need_ok(fd, "brightness read", 0x0F, 0x84, BRIGHTNESS_SIZE, bytes([VARSTORE, led])).args[2]


def write(fd, cls, cmd, size, args):
    status = exchange(fd, cls, cmd, size, args).status_name()
    time.sleep(0.02)
    return status


def decoded(args):
    """What decode_effect reads: the effect byte, and the colour for static/breathing."""
    effect = args[2]
    rgb = tuple(args[6:9]) if effect in (STATIC, BREATHING) else None
    return effect, rgb


def show_effect(args):
    effect, rgb = decoded(args)
    name = NAMES.get(effect, f"{effect:#04x}")
    colour = f" {rgb[0]:02x}{rgb[1]:02x}{rgb[2]:02x}" if rgb else ""
    return f"{name}{colour}  [{args.hex(' ')}]"


def step(fd, led, label, effect=None, brightness=None, look=""):
    """One or both writes, then read back. True if what was written stuck."""
    print(label, flush=True)
    good = True
    if effect is not None:
        size, args = effect_args(led, *effect)
        status = write(fd, 0x0F, 0x02, size, args)
        print(f"  wrote effect [{args.hex(' ')}]  -> {status}")
        back = read_effect(fd, led)
        want = (effect[0], tuple(effect[1]) if effect[0] in (STATIC, BREATHING) else None)
        same = decoded(back) == want
        print(f"  effect:     {show_effect(back)}  {'same' if same else 'DIFFERS'}")
        good &= status == "ok" and same
    if brightness is not None:
        status = write(fd, 0x0F, 0x04, BRIGHTNESS_SIZE, bytes([VARSTORE, led, brightness]))
        back = read_brightness(fd, led)
        same = back == brightness
        print(f"  wrote brightness {brightness}  -> {status}")
        print(f"  brightness: {back}  {'same' if same else 'DIFFERS'}")
        good &= status == "ok" and same
    if look:
        print(f"  look: {look}", flush=True)
    return good


def steps():
    return [
        ("1. static red", dict(effect=(STATIC, (0xFF, 0, 0)), look="red?")),
        ("2. static blue", dict(effect=(STATIC, (0, 0, 0xFF)), look="blue, not green or off?")),
        ("3. breathing green", dict(effect=(BREATHING, (0, 0xFF, 0)), look="green, fading in and out?")),
        ("4. spectrum", dict(effect=(SPECTRUM, ()), look="cycling colours?")),
        ("5. off", dict(effect=(NONE, ()), look="dark?")),
        ("6. static white, brightness 128", dict(effect=(STATIC, (0xFF, 0xFF, 0xFF)), brightness=128, look="white, about half?")),
        ("7. brightness 32", dict(brightness=32, look="dimmer still?")),
    ]


def pause(hold):
    """Enter on a terminal; a timer with --hold or without one (5 s)."""
    if hold is None and sys.stdin.isatty():
        input("  Enter for the next step, Ctrl-C to restore and stop ")
    else:
        time.sleep(5.0 if hold is None else hold)


def restore(fd, led, effect0, bright0):
    """Effect as read, else by decoded mode; then brightness. True if all back."""
    verbatim = bytes([VARSTORE]) + effect0[1:]
    status = write(fd, 0x0F, 0x02, EFFECT_SIZE, verbatim)
    back = read_effect(fd, led)
    effect_back = back[1:] == effect0[1:]
    if not effect_back:
        print(f"  exact bytes -> {status}, read back [{back.hex(' ')}]; trying the decoded mode")
        effect, rgb = decoded(effect0)
        if effect in NAMES:
            size, args = effect_args(led, effect, rgb or ())
            write(fd, 0x0F, 0x02, size, args)
            back = read_effect(fd, led)
            if decoded(back) == decoded(effect0):
                print("  mode and colour are back; the other bytes may not be")
    write(fd, 0x0F, 0x04, BRIGHTNESS_SIZE, bytes([VARSTORE, led, bright0]))
    bright = read_brightness(fd, led)
    print(f"after\n  effect:     {show_effect(back)}\n  brightness: {bright}")
    return back[1:] == effect0[1:] and bright == bright0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("node", help="/dev/hidrawN, the config interface")
    parser.add_argument("led", type=lambda s: int(s, 16), help="LED id, hex: 04 DeathAdder, 0a Pro Click")
    parser.add_argument(
        "--hold",
        type=float,
        help="seconds to hold each step instead of waiting for Enter",
    )
    opts = parser.parse_args()

    product, name = razer_node(opts.node)
    led = opts.led
    print(f"# {opts.node}  1532:{product:04x}  {name}  LED {led:02x}")
    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        effect0, bright0 = read_effect(fd, led), read_brightness(fd, led)
        print(f"before\n  effect:     {show_effect(effect0)}\n  brightness: {bright0}", flush=True)

        results = []
        try:
            for label, kw in steps():
                results.append((label, step(fd, led, label, **kw)))
                pause(opts.hold)
        except WireError as e:
            print(f"stopped: {e}")
            results.append(("(stopped)", False))
        except (KeyboardInterrupt, EOFError):
            print("\nstopped by you")
            results.append(("(stopped by you)", False))
        finally:
            try:
                restored = restore(fd, led, effect0, bright0)
            except WireError as e:
                print(f"restore stopped: {e}\n  original effect [{effect0.hex(' ')}], brightness {bright0}")
                restored = False

        print("\nsummary")
        for label, good in results:
            print(f"  {'as written' if good else 'NOT as written'}  {label}")
        if not restored:
            sys.exit("NOT RESTORED")
        print("restored")


if __name__ == "__main__":
    main()
