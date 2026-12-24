#!/usr/bin/env python3
"""Send serial CLI lines to the node and print everything it logs."""

import sys
import time

import serial

PORT = sys.argv[1] if len(sys.argv) > 1 else "/dev/cu.usbmodem101"
COMMANDS = sys.argv[2:]
DRAIN = 30.0


def drain(port, seconds):
    deadline = time.time() + seconds
    chunks = []
    while time.time() < deadline:
        data = port.read(4096)
        if data:
            chunks.append(data)
    return b"".join(chunks).decode("utf-8", "replace")


with serial.Serial(PORT, 115200, timeout=0.2) as port:
    print(drain(port, 3.0))
    for command in COMMANDS:
        port.write(b"\n")
        drain(port, 0.3)
        port.write((command + "\n").encode())
        print(drain(port, 6.0))
    print("---- live log (%.0fs) ----" % DRAIN)
    print(drain(port, DRAIN))
