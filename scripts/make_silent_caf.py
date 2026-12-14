#!/usr/bin/env python3
"""Writes a CAF file with 60 s of silence: 8000 Hz, mono, 8-bit linear PCM, uncompressed.

CAF 8-bit integer PCM is signed, so silence is 0x00. Size: 60 * 8000 = 480000 bytes of audio.
Usage: make_silent_caf.py [output.caf]
(On macOS the same file can be made with:  afconvert -f caff -d I8@8000 -c 1 in.wav out.caf)
"""
import struct
import sys

RATE, SECONDS = 8000, 60
out = sys.argv[1] if len(sys.argv) > 1 else "silent.caf"

audio = bytes(RATE * SECONDS)  # 0x00 = silence in signed 8-bit PCM
caf = b"caff" + struct.pack(">HH", 1, 0)                       # file header: version 1, flags 0
desc = struct.pack(">d4sIIIII", float(RATE), b"lpcm",
                   0,      # format flags: integer, (endianness irrelevant for 8 bit)
                   1,      # bytes per packet
                   1,      # frames per packet
                   1,      # channels per frame
                   8)      # bits per channel
caf += b"desc" + struct.pack(">q", len(desc)) + desc
caf += b"data" + struct.pack(">q", 4 + len(audio)) + struct.pack(">I", 0) + audio  # edit count + samples
with open(out, "wb") as f:
    f.write(caf)
print(f"wrote {out}: {len(caf)} bytes")
