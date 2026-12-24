#!/usr/bin/env python3
"""Set the management-server origin over the serial CLI and print the device log."""

import sys
import time

import serial

PORT = sys.argv[1] if len(sys.argv) > 1 else "/dev/cu.usbmodem101"
URL = sys.argv[2] if len(sys.argv) > 2 else "http://10.10.10.115"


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
    port.write(b"\n")
    print(drain(port, 1.0))
    port.write(b"status\n")
    print(drain(port, 2.0))
    port.write(("server " + URL + "\n").encode())
    print(drain(port, 2.0))
    port.write(b"status\n")
    print(drain(port, 2.0))
    print("---- live log (25s) ----")
    print(drain(port, 25.0))
