#!/usr/bin/env python3
"""ALVR Lite benchmark recorder and comparator.

Works with both upstream ALVR and ALVR Lite (same statistics events), so the two can be compared
under identical conditions. Only the Python standard library is required. `psutil` is used for CPU
and RAM metrics when installed (pip install psutil).

Usage:
  python alvr_bench.py record --label original --duration 300 --warmup 30
  python alvr_bench.py record --label lite --duration 300 --warmup 30
  python alvr_bench.py compare runs/original-*/summary.json runs/lite-*/summary.json

What is recorded:
  - every per-frame statistics event sent by the streamer (GraphStatistics): FPS, game time,
    compositor, encode, network, decode, decoder queue, client compositor, vsync queue, total latency,
    bitrate
  - ALVR Lite hardware telemetry events (1 Hz), when available
  - nvidia-smi samples (1 Hz): temperature, utilization, VRAM, power, clocks, throttle reasons
  - CPU usage, CPU frequency, RAM (psutil) and CPU temperature (psutil on Linux, or
    LibreHardwareMonitor on Windows with --lhm)

Nothing is invented: metrics that cannot be measured on your system are reported as null.
"""

import argparse
import base64
import csv
import datetime
import json
import math
import os
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time

try:
    import psutil  # optional
except ImportError:  # pragma: no cover
    psutil = None

GRAPH_FIELDS = [
    "total_pipeline_latency_s",
    "game_time_s",
    "server_compositor_s",
    "encoder_s",
    "network_s",
    "decoder_s",
    "decoder_queue_s",
    "client_compositor_s",
    "vsync_queue_s",
    "client_fps",
    "server_fps",
    "throughput_bps",
    "bitrate_bps",
]

NVSMI_FIELDS = [
    "temperature.gpu",
    "utilization.gpu",
    "memory.used",
    "memory.total",
    "power.draw",
    "clocks.gr",
    "clocks.mem",
    "clocks_throttle_reasons.active",
]

THROTTLE_THERMAL_MASK = 0x20 | 0x40 | 0x8
THROTTLE_POWER_MASK = 0x4 | 0x80


# --------------------------------------------------------------------------------------------------
# Minimal WebSocket client (RFC 6455), enough for the ALVR events endpoint
# --------------------------------------------------------------------------------------------------
class WebSocket:
    def __init__(self, host, port, path, timeout=5.0):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n"
            "X-ALVR: true\r\n"
            "\r\n"
        )
        self.sock.sendall(request.encode())
        response = b""
        while b"\r\n\r\n" not in response:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise ConnectionError("connection closed during handshake")
            response += chunk
        header, self.buffer = response.split(b"\r\n\r\n", 1)
        if b" 101 " not in header.split(b"\r\n", 1)[0]:
            raise ConnectionError("websocket handshake failed: " + header.decode(errors="replace"))
        self.sock.settimeout(1.0)

    def _read_exact(self, size):
        while len(self.buffer) < size:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("connection closed")
            self.buffer += chunk
        data, self.buffer = self.buffer[:size], self.buffer[size:]
        return data

    def _send_frame(self, opcode, payload=b""):
        mask = os.urandom(4)
        header = bytes([0x80 | opcode])
        length = len(payload)
        if length < 126:
            header += bytes([0x80 | length])
        elif length < 65536:
            header += bytes([0x80 | 126]) + struct.pack(">H", length)
        else:
            header += bytes([0x80 | 127]) + struct.pack(">Q", length)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(header + mask + masked)

    def recv_text(self):
        """Return the next text message, or None on timeout."""
        message = b""
        while True:
            try:
                first, second = self._read_exact(2)
            except socket.timeout:
                if message:
                    continue
                return None
            fin = first & 0x80
            opcode = first & 0x0F
            length = second & 0x7F
            if length == 126:
                length = struct.unpack(">H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack(">Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if second & 0x80 else None
            payload = self._read_exact(length)
            if mask:
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))

            if opcode == 0x8:
                raise ConnectionError("server closed the websocket")
            if opcode == 0x9:
                self._send_frame(0xA, payload)
                continue
            if opcode in (0x1, 0x0, 0x2):
                message += payload
                if fin:
                    return message.decode(errors="replace")

    def close(self):
        try:
            self._send_frame(0x8)
        except OSError:
            pass
        self.sock.close()


# --------------------------------------------------------------------------------------------------
# Hardware samplers
# --------------------------------------------------------------------------------------------------
def parse_number(text):
    text = text.strip()
    if not text or "N/A" in text or "Not Supported" in text or text.startswith("["):
        return None
    try:
        return float(int(text, 16)) if text.startswith("0x") else float(text)
    except ValueError:
        return None


def sample_nvidia_smi():
    if not shutil.which("nvidia-smi"):
        return None
    try:
        output = subprocess.run(
            ["nvidia-smi", "--query-gpu=" + ",".join(NVSMI_FIELDS), "--format=csv,noheader,nounits"],
            capture_output=True,
            text=True,
            timeout=3,
        ).stdout.strip().splitlines()
    except (OSError, subprocess.SubprocessError):
        return None
    if not output:
        return None
    values = [parse_number(v) for v in output[0].split(",")]
    sample = dict(zip(NVSMI_FIELDS, values))
    reasons = sample.get("clocks_throttle_reasons.active")
    sample["gpu_thermal_throttling"] = (
        None if reasons is None else int(int(reasons) & THROTTLE_THERMAL_MASK != 0)
    )
    sample["gpu_power_throttling"] = (
        None if reasons is None else int(int(reasons) & THROTTLE_POWER_MASK != 0)
    )
    return sample


def sample_lhm_cpu_temperature():
    """CPU package temperature from LibreHardwareMonitor's WMI provider (Windows, LHM running)."""
    command = (
        "Get-CimInstance -Namespace root/LibreHardwareMonitor -ClassName Sensor "
        "| Where-Object { $_.SensorType -eq 'Temperature' -and $_.Name -match 'Package|Tctl|Core Max' } "
        "| Measure-Object -Property Value -Maximum | Select-Object -ExpandProperty Maximum"
    )
    try:
        output = subprocess.run(
            ["powershell", "-NoProfile", "-Command", command],
            capture_output=True,
            text=True,
            timeout=5,
        ).stdout.strip()
        return parse_number(output)
    except (OSError, subprocess.SubprocessError):
        return None


def sample_system(use_lhm):
    sample = {"cpu_usage_percent": None, "cpu_max_core_usage_percent": None,
              "cpu_frequency_mhz": None, "ram_used_mb": None, "cpu_temperature_c": None}
    if psutil:
        per_core = psutil.cpu_percent(interval=None, percpu=True)
        if per_core:
            sample["cpu_usage_percent"] = sum(per_core) / len(per_core)
            # A single saturated core limits the framerate even when the average looks low
            sample["cpu_max_core_usage_percent"] = max(per_core)
        frequency = psutil.cpu_freq()
        if frequency:
            sample["cpu_frequency_mhz"] = frequency.current
        sample["ram_used_mb"] = psutil.virtual_memory().used / (1024 * 1024)
        if hasattr(psutil, "sensors_temperatures"):
            try:
                temperatures = psutil.sensors_temperatures()
            except Exception:  # noqa: BLE001
                temperatures = {}
            values = [
                entry.current
                for name, entries in temperatures.items()
                if name in ("coretemp", "k10temp", "zenpower", "cpu_thermal", "acpitz")
                for entry in entries
                if entry.current
            ]
            if values:
                sample["cpu_temperature_c"] = max(values)
    if use_lhm and sample["cpu_temperature_c"] is None:
        sample["cpu_temperature_c"] = sample_lhm_cpu_temperature()
    return sample


# --------------------------------------------------------------------------------------------------
# Statistics helpers
# --------------------------------------------------------------------------------------------------
def percentile(values, q):
    values = sorted(v for v in values if v is not None and not math.isnan(v))
    if not values:
        return None
    position = (len(values) - 1) * q
    low = math.floor(position)
    high = math.ceil(position)
    if low == high:
        return values[low]
    return values[low] + (values[high] - values[low]) * (position - low)


def mean(values):
    values = [v for v in values if v is not None and not math.isnan(v)]
    return sum(values) / len(values) if values else None


def describe(values, scale=1.0):
    values = [v * scale for v in values if v is not None]
    if not values:
        return None
    return {
        "mean": mean(values),
        "p50": percentile(values, 0.50),
        "p95": percentile(values, 0.95),
        "p99": percentile(values, 0.99),
        "max": max(values),
    }


def fps_summary(fps_values, target_fps):
    """FPS statistics computed from per-frame instantaneous FPS (1 / frame interval).

    1% low / 0.1% low: FPS corresponding to the 99th / 99.9th percentile of frame time.
    Spikes: frames whose frame time exceeds 1.5x the target frame interval.
    """
    frame_times = [1.0 / f for f in fps_values if f and f > 0]
    if not frame_times:
        return None
    target_interval = 1.0 / target_fps
    spikes = sum(1 for t in frame_times if t > 1.5 * target_interval)
    total_time = sum(frame_times)
    return {
        "average_fps": len(frame_times) / total_time,
        "one_percent_low_fps": 1.0 / percentile(frame_times, 0.99),
        "point_one_percent_low_fps": 1.0 / percentile(frame_times, 0.999),
        "min_fps": 1.0 / max(frame_times),
        "frames_below_90_percent_target": sum(1 for t in frame_times if 1.0 / t < 0.9 * target_fps),
        "spikes_over_1_5x_interval": spikes,
        "spikes_per_minute": spikes / (total_time / 60.0),
    }


# --------------------------------------------------------------------------------------------------
# record
# --------------------------------------------------------------------------------------------------
def record(args):
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    run_dir = os.path.join(args.output_dir, f"{args.label}-{stamp}")
    os.makedirs(run_dir, exist_ok=True)

    print(f"Connecting to ws://{args.host}:{args.port}/api/events ...")
    try:
        ws = WebSocket(args.host, args.port, "/api/events")
    except OSError as error:
        sys.exit(f"Cannot connect to the ALVR streamer: {error}. Is SteamVR running with ALVR?")

    frames = []
    telemetry = []
    hardware = []
    summaries = []
    stop = threading.Event()
    lock = threading.Lock()
    start_time = time.monotonic()

    def hardware_loop():
        if psutil:
            psutil.cpu_percent(interval=None, percpu=True)
        while not stop.is_set():
            t = time.monotonic() - start_time
            sample = {"t": t}
            nvsmi = sample_nvidia_smi()
            if nvsmi:
                sample.update(nvsmi)
            sample.update(sample_system(args.lhm))
            with lock:
                hardware.append(sample)
            stop.wait(1.0)

    hardware_thread = threading.Thread(target=hardware_loop, daemon=True)
    hardware_thread.start()

    end_time = start_time + args.warmup + args.duration
    last_progress = 0
    print(f"Warm-up {args.warmup}s, then recording {args.duration}s. Play normally in VR.")
    try:
        while time.monotonic() < end_time:
            message = ws.recv_text()
            if message is None:
                continue
            try:
                event = json.loads(message)
            except json.JSONDecodeError:
                continue
            event_type = event.get("event_type", {})
            kind = event_type.get("id")
            data = event_type.get("data")
            t = time.monotonic() - start_time
            if t < args.warmup:
                continue
            if kind == "GraphStatistics":
                row = {"t": t}
                for field in GRAPH_FIELDS:
                    row[field] = data.get(field)
                directives = data.get("bitrate_directives") or {}
                row["requested_bitrate_bps"] = directives.get("requested_bitrate_bps")
                row["thermal_limiter_multiplier"] = directives.get("thermal_limiter_multiplier")
                frames.append(row)
            elif kind == "HardwareTelemetry":
                data = dict(data)
                data["t"] = t
                telemetry.append(data)
            elif kind == "StatisticsSummary":
                data = dict(data)
                data["t"] = t
                summaries.append(data)

            if int(t) // 10 != last_progress:
                last_progress = int(t) // 10
                print(f"  {t:6.0f}s  frames: {len(frames)}")
    except KeyboardInterrupt:
        print("Interrupted, saving what was recorded")
    finally:
        stop.set()
        ws.close()
        hardware_thread.join(timeout=5)

    write_csv(os.path.join(run_dir, "frames.csv"), frames)
    write_csv(os.path.join(run_dir, "hardware.csv"), hardware)
    write_csv(os.path.join(run_dir, "lite_telemetry.csv"), telemetry)
    write_csv(os.path.join(run_dir, "summaries.csv"), summaries)

    summary = summarize(args, frames, hardware, telemetry)
    with open(os.path.join(run_dir, "summary.json"), "w", encoding="utf-8") as file:
        json.dump(summary, file, indent=2)

    print_summary(summary)
    print(f"\nSaved to {run_dir}")


def write_csv(path, rows):
    if not rows:
        return
    keys = []
    for row in rows:
        for key in row:
            if key not in keys and not isinstance(row[key], (dict, list)):
                keys.append(key)
    with open(path, "w", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, fieldnames=keys, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(rows)


def summarize(args, frames, hardware, telemetry):
    duration = (frames[-1]["t"] - frames[0]["t"]) if len(frames) > 1 else 0.0

    def column(rows, key):
        return [row.get(key) for row in rows]

    def hardware_value(key, lite_key=None):
        values = [v for v in column(hardware, key) if v is not None]
        if not values and lite_key:
            values = [v for v in column(telemetry, lite_key) if v is not None]
        return {"mean": mean(values), "max": max(values)} if values else None

    latencies = {
        name: describe(column(frames, field), 1000.0)
        for name, field in [
            ("total_ms", "total_pipeline_latency_s"),
            ("game_ms", "game_time_s"),
            ("server_compositor_ms", "server_compositor_s"),
            ("encode_ms", "encoder_s"),
            ("network_ms", "network_s"),
            ("decode_ms", "decoder_s"),
            ("decoder_queue_ms", "decoder_queue_s"),
            ("client_compositor_ms", "client_compositor_s"),
            ("vsync_queue_ms", "vsync_queue_s"),
        ]
    }

    delivered_fps = len(frames) / duration if duration > 0 else None

    throttling = [v for v in column(hardware, "gpu_thermal_throttling") if v is not None]
    power_throttling = [v for v in column(hardware, "gpu_power_throttling") if v is not None]

    return {
        "label": args.label,
        "recorded_at": datetime.datetime.now().isoformat(timespec="seconds"),
        "target_fps": args.target_fps,
        "duration_s": duration,
        "frames": len(frames),
        "notes": args.notes,
        "streamer_fps": fps_summary(column(frames, "server_fps"), args.target_fps),
        "headset_fps": fps_summary(column(frames, "client_fps"), args.target_fps),
        # Frames for which the headset reported statistics, i.e. decoded and displayed. Frames lost
        # on the network or dropped by the decoder do not produce statistics.
        "acknowledged_fps": delivered_fps,
        "acknowledged_ratio_of_target": (delivered_fps / args.target_fps) if delivered_fps else None,
        "latency": latencies,
        "bitrate_mbps": describe(column(frames, "requested_bitrate_bps"), 1e-6),
        "gpu_temperature_c": hardware_value("temperature.gpu", "gpu_temperature_c"),
        "gpu_utilization_percent": hardware_value("utilization.gpu", "gpu_utilization_percent"),
        "vram_used_mb": hardware_value("memory.used", "gpu_memory_used_mb"),
        "gpu_power_w": hardware_value("power.draw", "gpu_power_w"),
        "gpu_clock_mhz": hardware_value("clocks.gr", "gpu_clock_mhz"),
        "gpu_thermal_throttling_percent_of_time": (
            100.0 * sum(throttling) / len(throttling) if throttling else None
        ),
        "gpu_power_throttling_percent_of_time": (
            100.0 * sum(power_throttling) / len(power_throttling) if power_throttling else None
        ),
        "cpu_usage_percent": hardware_value("cpu_usage_percent", "cpu_usage_percent"),
        "cpu_max_core_usage_percent": hardware_value(
            "cpu_max_core_usage_percent", "cpu_max_core_usage_percent"
        ),
        "cpu_frequency_mhz": hardware_value("cpu_frequency_mhz", "cpu_frequency_mhz"),
        "cpu_temperature_c": hardware_value("cpu_temperature_c", "cpu_temperature_c"),
        "ram_used_mb": hardware_value("ram_used_mb", "ram_used_mb"),
        # ALVR Lite only
        "lite_frame_loss_percent": mean(column(telemetry, "frame_loss_percent")),
        "lite_idr_requests_per_s": mean(column(telemetry, "idr_requests_per_sec")),
        "lite_server_drops_per_s": mean(column(telemetry, "server_dropped_frames_per_sec")),
        "lite_governor_levels": {
            level: sum(1 for row in telemetry if row.get("thermal_level") == level)
            for level in ("Normal", "Warm", "Hot", "Critical")
        }
        if telemetry
        else None,
    }


def print_summary(summary):
    print(f"\n=== {summary['label']} ({summary['duration_s']:.0f}s, {summary['frames']} frames) ===")
    streamer = summary["streamer_fps"]
    if streamer:
        print(
            f"Streamer FPS: avg {streamer['average_fps']:.1f}, 1% low {streamer['one_percent_low_fps']:.1f}, "
            f"0.1% low {streamer['point_one_percent_low_fps']:.1f}, "
            f"spikes/min {streamer['spikes_per_minute']:.2f}"
        )
    for name, stats in summary["latency"].items():
        if stats:
            print(f"{name:>22}: mean {stats['mean']:.2f}  p95 {stats['p95']:.2f}  p99 {stats['p99']:.2f}")
    for key in ("gpu_temperature_c", "vram_used_mb", "gpu_power_w", "cpu_usage_percent",
                "cpu_temperature_c"):
        value = summary.get(key)
        if value:
            print(f"{key:>22}: mean {value['mean']:.1f}  max {value['max']:.1f}")


# --------------------------------------------------------------------------------------------------
# compare
# --------------------------------------------------------------------------------------------------
# (path in summary, label, True if higher is better)
COMPARED_METRICS = [
    (("streamer_fps", "average_fps"), "Streamer FPS (avg)", True),
    (("streamer_fps", "one_percent_low_fps"), "Streamer FPS (1% low)", True),
    (("streamer_fps", "point_one_percent_low_fps"), "Streamer FPS (0.1% low)", True),
    (("streamer_fps", "min_fps"), "Streamer FPS (min)", True),
    (("streamer_fps", "spikes_per_minute"), "Frame time spikes / min", False),
    (("headset_fps", "average_fps"), "Headset FPS (avg)", True),
    (("acknowledged_fps",), "Frames displayed / s", True),
    (("latency", "total_ms", "mean"), "Total latency (ms, mean)", False),
    (("latency", "total_ms", "p99"), "Total latency (ms, p99)", False),
    (("latency", "game_ms", "mean"), "Game time (ms)", False),
    (("latency", "server_compositor_ms", "mean"), "Server compositor (ms)", False),
    (("latency", "encode_ms", "mean"), "Encode (ms, mean)", False),
    (("latency", "encode_ms", "p99"), "Encode (ms, p99)", False),
    (("latency", "network_ms", "mean"), "Network (ms, mean)", False),
    (("latency", "decode_ms", "mean"), "Decode (ms, mean)", False),
    (("latency", "decoder_queue_ms", "mean"), "Decoder queue (ms)", False),
    (("latency", "vsync_queue_ms", "mean"), "VSync queue (ms)", False),
    (("bitrate_mbps", "mean"), "Bitrate (Mbps)", None),
    (("gpu_temperature_c", "mean"), "GPU temperature (°C, mean)", False),
    (("gpu_temperature_c", "max"), "GPU temperature (°C, max)", False),
    (("gpu_utilization_percent", "mean"), "GPU utilization (%)", None),
    (("vram_used_mb", "max"), "VRAM used (MB, max)", False),
    (("gpu_power_w", "mean"), "GPU power (W)", False),
    (("gpu_clock_mhz", "mean"), "GPU clock (MHz)", None),
    (("gpu_thermal_throttling_percent_of_time",), "GPU thermal throttling (% time)", False),
    (("cpu_usage_percent", "mean"), "CPU usage (%)", False),
    (("cpu_max_core_usage_percent", "mean"), "Busiest CPU core (%)", False),
    (("cpu_temperature_c", "mean"), "CPU temperature (°C, mean)", False),
    (("cpu_temperature_c", "max"), "CPU temperature (°C, max)", False),
    (("ram_used_mb", "mean"), "RAM used (MB)", False),
]


def lookup(summary, path):
    value = summary
    for key in path:
        if not isinstance(value, dict):
            return None
        value = value.get(key)
    return value if isinstance(value, (int, float)) else None


def compare(args):
    with open(args.baseline, encoding="utf-8") as file:
        baseline = json.load(file)
    with open(args.candidate, encoding="utf-8") as file:
        candidate = json.load(file)

    lines = [
        f"| Metric | {baseline['label']} | {candidate['label']} | Change | |",
        "|---|---:|---:|---:|---|",
    ]
    for path, name, higher_is_better in COMPARED_METRICS:
        a = lookup(baseline, path)
        b = lookup(candidate, path)
        if a is None and b is None:
            continue
        a_text = "n/a" if a is None else f"{a:.2f}"
        b_text = "n/a" if b is None else f"{b:.2f}"
        if a is None or b is None or a == 0:
            change, verdict = "", ""
        else:
            delta = (b - a) / abs(a) * 100.0
            change = f"{delta:+.1f}%"
            if higher_is_better is None or abs(delta) < 1.0:
                verdict = ""
            elif (delta > 0) == higher_is_better:
                verdict = "better"
            else:
                verdict = "worse"
        lines.append(f"| {name} | {a_text} | {b_text} | {change} | {verdict} |")

    for summary in (baseline, candidate):
        if summary.get("duration_s", 0) < 120:
            lines.append(
                f"\nWarning: run '{summary['label']}' is shorter than 120 s; results are noisy."
            )
    report = "\n".join(lines)
    print(report)
    if args.output:
        with open(args.output, "w", encoding="utf-8") as file:
            file.write(report + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    subparsers = parser.add_subparsers(dest="command", required=True)

    record_parser = subparsers.add_parser("record", help="record a benchmark run")
    record_parser.add_argument("--label", required=True, help="e.g. original or lite")
    record_parser.add_argument("--duration", type=float, default=300, help="seconds to record")
    record_parser.add_argument("--warmup", type=float, default=30, help="seconds to skip first")
    record_parser.add_argument("--target-fps", type=float, default=72.0)
    record_parser.add_argument("--host", default="127.0.0.1")
    record_parser.add_argument("--port", type=int, default=8082, help="ALVR web server port")
    record_parser.add_argument("--output-dir", default="runs")
    record_parser.add_argument("--notes", default="", help="free text: game, scene, settings...")
    record_parser.add_argument(
        "--lhm", action="store_true",
        help="Windows: read the CPU temperature from LibreHardwareMonitor (must be running)",
    )

    compare_parser = subparsers.add_parser("compare", help="compare two summary.json files")
    compare_parser.add_argument("baseline")
    compare_parser.add_argument("candidate")
    compare_parser.add_argument("--output", help="write the markdown table to this file")

    args = parser.parse_args()
    if args.command == "record":
        record(args)
    else:
        compare(args)


if __name__ == "__main__":
    main()
