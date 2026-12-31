#!/usr/bin/env python3
"""Read PID GPU activity during an idle interval. No device-wide estimates."""
import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET


def memory_bytes(value):
    parts = value.split()
    if not parts or not parts[0].isdecimal() or len(parts) > 2:
        return None
    unit = parts[1] if len(parts) == 2 else "B"
    factor = {"B": 1, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3}.get(unit)
    return int(parts[0]) * factor if factor else None


def drm(proc, vram=False):
    counters = {}
    for fd in (proc / "fdinfo").iterdir():
        try:
            text = fd.read_text(errors="replace")
            if "drm-client-id:" not in text:
                continue
            info = dict(line.split(":", 1) for line in text.splitlines() if ":" in line)
            client = info.get("drm-client-id", "").strip()
            if not client.isdecimal():
                continue
            device = info.get("drm-pdev", "").strip()
            if not device:
                dev = (proc / "fd" / fd.name).stat().st_rdev
                node = Path(f"/sys/dev/char/{os.major(dev)}:{os.minor(dev)}/device")
                device = node.resolve(strict=True).name
        except OSError:  # A descriptor may close during a scan.
            continue
        if vram:
            # Resident objects can be shared across clients. Never sum clients.
            if info.get("drm-driver", "").strip() == "amdgpu" and "drm-memory-vram" in info:
                info.setdefault("drm-resident-vram", info["drm-memory-vram"])
            for key, value in info.items():
                match = re.fullmatch(r"drm-resident-((?:vram|local)\d*)", key)
                if match and (size := memory_bytes(value)) is not None:
                    counters.setdefault(f"{device}/client:{client}/{match[1]}", size)
            continue
        for engine, ns in re.findall(r"^drm-engine-([^:]+):[ \t]*(\d+) ns$", text, re.M):
            cap = info.get("drm-engine-capacity-" + engine, "1").strip()
            if cap.isdecimal() and int(cap):
                # Multiple descriptors can point to the same DRM client.
                counters.setdefault((device, engine, client, int(cap)), int(ns))
    return counters


def delta(before, after, elapsed):
    busy = defaultdict(int)
    invalid = set()
    for key in before.keys() | after.keys():
        dev, engine, _, capacity = key
        label = f"{dev}/{engine}"
        if key not in before or key not in after or after[key] < before[key]:
            invalid.add(label)
        else:
            busy[label] += (after[key] - before[key]) / capacity
    return {k: round(100 * v / elapsed, 4) for k, v in busy.items() if k not in invalid}


def sample_drm(proc, count, delay):
    before = drm(proc)
    result = []
    start = time.monotonic_ns()
    for _ in range(count):
        if not before:
            break
        time.sleep(delay)
        after = drm(proc)
        end = time.monotonic_ns()
        result.append(delta(before, after, end - start))
        before, start = after, end
    return result


def pmon(text, pid):
    # -o T adds a timestamp. Keep one SM percentage per device and sample.
    samples = {}
    for line in text.splitlines():
        fields = line.split()
        if len(fields) < 5 or not fields[1].isdecimal():
            continue
        stamp, gpu, process, _, sm = fields[:5]
        row = samples.setdefault(stamp, {})
        if process == str(pid) and sm.isdecimal():
            key = f"nvidia:{gpu}/sm"
            value = int(sm)
            row[key] = value if row.get(key, value) == value else None
    return list(samples.values())


def sample_nvidia(pid, count, delay):
    cmd = ["nvidia-smi", "pmon", "-s", "u", "-o", "T", "-c", str(count), "-d", str(delay)]
    run = subprocess.run(cmd, capture_output=True, text=True, timeout=count * delay + 10)
    if run.returncode:
        raise OSError((run.stderr or run.stdout).strip() or "nvidia-smi pmon failed")
    return pmon(run.stdout, pid)


def nvidia_memory(xml, pid):
    out = {}
    for gpu in ET.fromstring(xml).findall("gpu"):
        for proc in gpu.findall("processes/process_info"):
            if proc.findtext("pid") != str(pid):
                continue
            device = gpu.get("id") or gpu.findtext("uuid")
            if not device:
                continue
            for field in ("gpu_instance_id", "compute_instance_id"):
                value = proc.findtext(field, "")
                if value.isdecimal():
                    device += f"/{field}:{value}"
            size = memory_bytes(proc.findtext("used_memory", ""))
            if size is not None:
                out[device] = size if out.get(device, size) == size else None
    return out


def sample_memory(source, proc, args):
    rows = []
    for i in range(args.count):
        if i:
            time.sleep(args.delay)
        if source == "drm":
            row = drm(proc, vram=True)
        else:
            run = subprocess.run(["nvidia-smi", "-q", "-x"], capture_output=True, timeout=10)
            if run.returncode:
                raise OSError(run.stderr.decode(errors="replace").strip() or "nvidia-smi failed")
            row = nvidia_memory(run.stdout, args.pid)
        if not i and not row:
            break
        rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int)
    parser.add_argument("-n", "--count", type=int, default=5)
    parser.add_argument("-d", "--delay", type=int, default=1, help="seconds per sample")
    parser.add_argument("--source", choices=["auto", "drm", "nvidia"], default="auto")
    parser.add_argument("--vram", action="store_true", help="resident VRAM bytes per DRM client or NVIDIA process memory bytes per GPU")
    args = parser.parse_args()
    if min(args.pid, args.count, args.delay) < 1:
        parser.error("PID, count and delay must be positive")
    proc = Path(f"/proc/{args.pid}")

    def started():
        return (proc / "stat").read_text().rsplit(")", 1)[1].split()[19]

    start = started()
    errors = []
    for source in ("drm", "nvidia"):
        if args.source not in ("auto", source):
            continue
        try:
            if args.vram:
                rows = sample_memory(source, proc, args)
            elif source == "drm":
                rows = sample_drm(proc, args.count, args.delay)
            else:
                rows = sample_nvidia(args.pid, args.count, args.delay)
        except (OSError, subprocess.TimeoutExpired, ET.ParseError) as exc:
            errors.append(f"{source}: {exc}")
            continue
        if started() != start:
            sys.exit("PID changed during measurement")
        metrics = sorted({k for row in rows for k, v in row.items() if v is not None})
        if metrics:
            unit = "vram_bytes" if args.vram else "percent"
            print(json.dumps({"pid": args.pid, "source": source, "interval_s": args.delay,
                              unit: {k: [row.get(k) for row in rows] for k in metrics}}))
            return
        errors.append(f"{source}: no numeric process {'VRAM' if args.vram else 'engine'} samples")
    sys.exit("GPU measurement unavailable. " + ". ".join(errors))


if __name__ == "__main__":
    try:
        main()
    except OSError as exc:
        sys.exit(f"Cannot measure process: {exc}")
