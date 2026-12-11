#!/usr/bin/env python3
"""bwrap wrapper for Docker Flatpak builds under emulation (e.g. x86_64 on Apple Silicon).

Strips `--seccomp <fd>` from both direct argv and NUL-delimited `--args <fd>`
streams before exec'ing `/usr/bin/bwrap.real`, avoiding `prctl(PR_SET_SECCOMP) -> EINVAL`
under Rosetta/QEMU user-mode emulation. Only installed in the Docker build image.
"""

import os
import sys


def read_all(fd: int) -> bytes:
    chunks = []
    while True:
        chunk = os.read(fd, 65536)
        if not chunk:
            break
        chunks.append(chunk)
    return b"".join(chunks)


def strip_seccomp_from_nul_args(raw: bytes) -> bytes:
    if not raw:
        return raw
    trailing_nul = raw.endswith(b"\x00")
    tokens = raw[:-1].split(b"\x00") if trailing_nul else raw.split(b"\x00")
    out = []
    i = 0
    while i < len(tokens):
        if tokens[i] == b"--":
            out.extend(tokens[i:])
            break
        if tokens[i] == b"--seccomp" and i + 1 < len(tokens):
            i += 2
            continue
        out.append(tokens[i])
        i += 1
    result = b"\x00".join(out)
    if trailing_nul and out:
        result += b"\x00"
    return result


def main() -> None:
    args = sys.argv[1:]
    new_args = []
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "--":
            new_args.extend(args[i:])
            break
        if arg == "--seccomp" and i + 1 < len(args):
            i += 2
            continue
        if arg == "--args" and i + 1 < len(args):
            orig_fd = int(args[i + 1])
            filtered = strip_seccomp_from_nul_args(read_all(orig_fd))
            os.close(orig_fd)
            mfd = os.memfd_create("bwrap-args", 0)
            os.set_inheritable(mfd, True)
            view = memoryview(filtered)
            written = 0
            while written < len(filtered):
                written += os.write(mfd, view[written:])
            os.lseek(mfd, 0, os.SEEK_SET)
            new_args.extend(["--args", str(mfd)])
            i += 2
            continue
        new_args.append(arg)
        i += 1

    os.execv("/usr/bin/bwrap.real", ["/usr/bin/bwrap.real", *new_args])


if __name__ == "__main__":
    main()
