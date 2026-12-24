# -*- coding: utf-8 -*-
"""
End-to-end check of the built Windows executable against a virtual disk.

Runs in CI only (it needs Administrator and creates/erases a VHD). Unlike the
unit tests nothing is faked: real enumeration, wipe, raw write and read-back.

    python tests/windows_vhd_flash.py dist/BananaLinuxFlasher.exe
"""

from __future__ import annotations

import gzip
import json
import os
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import flash_banana as fb  # noqa: E402

MIB = 1 << 20


def diskpart(*lines: str) -> None:
    with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False) as handle:
        handle.write("\n".join(lines) + "\n")
    try:
        subprocess.run(["diskpart", "/s", handle.name], check=True)
    finally:
        os.unlink(handle.name)


def powershell(script: str) -> str:
    return subprocess.run(["powershell", "-NoProfile", "-Command", script],
                          check=True, capture_output=True, text=True).stdout.strip()


def read_disk(path: str, size: int) -> bytes:
    data = bytearray()
    with open(path, "rb", buffering=0) as disk:
        while len(data) < size:
            block = disk.read(MIB)
            if not block:
                break
            data += block
    return bytes(data[:size])


def changed_sectors(old: bytes, new: bytes) -> list[int]:
    return [i // 512 for i in range(0, len(old), 512)
            if old[i:i + 512] != new[i:i + 512]]


def make_image() -> bytes:
    """Random data behind a valid MBR with one Linux partition, ragged tail."""
    mbr = bytearray(512)
    mbr[440:444] = b"BNNA"
    mbr[446:462] = (bytes([0, 0, 2, 0, 0x83, 0, 0, 0])
                    + (2048).to_bytes(4, "little") + (65536).to_bytes(4, "little"))
    mbr[510:512] = b"\x55\xaa"
    return bytes(mbr) + os.urandom(48 * MIB) + b"tail!"


def run_helper(exe: str, workdir: str, image: str, device: dict,
               total: int) -> dict:
    request = {
        "image": image, "device": device, "total": total,
        "status_file": os.path.join(workdir, "status.ndjson"),
        "log_file": os.path.join(workdir, "worker.log"),
        "result_file": os.path.join(workdir, "result.json"),
    }
    for key in ("status_file", "log_file", "result_file"):
        if os.path.exists(request[key]):
            os.unlink(request[key])
    path = os.path.join(workdir, "request.json")
    with open(path, "w", encoding="utf-8") as handle:
        json.dump(request, handle)
    code = subprocess.run([exe, fb.PRIVILEGED_WRITE_FLAG, path],
                          timeout=300).returncode
    with open(request["log_file"], encoding="utf-8") as handle:
        print(handle.read())
    with open(request["result_file"], encoding="utf-8") as handle:
        result = json.load(handle)
    print("helper exit", code, result)
    assert result["ok"] == (code == 0)
    return result


def main() -> int:
    if not os.environ.get("GITHUB_ACTIONS"):
        print("Refusing to run outside CI.")
        return 2
    exe = os.path.abspath(sys.argv[1])

    # 1. The disk Windows runs from is found and protected.
    before = fb.list_devices()
    for device in before:
        print(ascii(device))
    os_disk = int(powershell(
        "(Get-Partition -DriveLetter $env:SystemDrive[0]).DiskNumber"))
    system = next(d for d in before if d["index"] == os_disk)
    assert system["protected"], "the OS disk is not protected"
    sizes = json.loads(powershell(
        "ConvertTo-Json @(Get-Disk | ForEach-Object "
        "{ @{ n = $_.Number; s = $_.Size } })"))
    assert {d["n"]: d["s"] for d in sizes} == {d["index"]: d["size"] for d in before}

    services = "(Get-Service ShellHWDetection).Status"
    settings = (fb._automount_enabled(), powershell(services))
    print("automount, ShellHWDetection:", settings)

    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as workdir:
        workdir = os.path.realpath(workdir)     # diskpart needs the long name
        vhd = os.path.join(workdir, "card.vhdx")
        # Attach a "card" with a mounted NTFS volume, as a used card would be.
        diskpart(f'create vdisk file="{vhd}" maximum=256 type=expandable',
                 f'select vdisk file="{vhd}"', "attach vdisk",
                 "create partition primary", "format fs=ntfs quick", "assign")
        try:
            time.sleep(3)
            known = {d["index"] for d in before}
            card, = [d for d in fb.list_devices() if d["index"] not in known]
            print("virtual card:", ascii(card))
            assert not card["protected"] and card["size"] == 256 * MIB

            content = make_image()
            image = os.path.join(workdir, "image.img.gz")
            with gzip.open(image, "wb", compresslevel=1) as handle:
                handle.write(content)
            total = len(content)

            # 2. Requests that must be refused without touching any disk.
            # Windows itself keeps writing inside the mounted volume, so only
            # the sectors before it count. A wipe or flash starts at sector 0.
            start = read_disk(card["path"], MIB)
            first = int.from_bytes(start[454:458], "little")
            assert 0 < first < 2048 and start[510:512] == b"\x55\xaa"
            time.sleep(5)
            print("volume starts at sector", first, "- changed while idle:",
                  changed_sectors(start, read_disk(card["path"], MIB)))
            forged = dict(system, protected=False)
            for device, size in ((forged, total),
                                 (dict(card, size=card["size"] + 512), total),
                                 (card, card["size"] + 1)):
                result = run_helper(exe, workdir, image, device, size)
                assert not result["ok"] and "Nothing was written" in result["error"]
            changed = changed_sectors(start, read_disk(card["path"], MIB))
            print("changed after the refusals:", changed)
            assert all(s >= first for s in changed), "a refusal wrote data"
            volume = start[first * 512:first * 512 + 512]
            assert volume[3:7] == b"NTFS" and first not in changed

            # 3. A real flash, read back byte for byte.
            result = run_helper(exe, workdir, image, card, total)
            assert result["ok"] and result["written"] == total, result
            assert read_disk(card["path"], total) == content, "read-back differs"

            # 4. The Windows settings paused for the write are back.
            after = (fb._automount_enabled(), powershell(services))
            assert after == settings, (settings, after)
        finally:
            powershell(f"Dismount-DiskImage -ImagePath '{vhd}'")
    print("VHD flash check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
