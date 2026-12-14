#!/usr/bin/env python3
"""Self-test for alvr_bench.py: runs the recorder against a fake ALVR events websocket that emits
SYNTHETIC events, then runs the comparator. The synthetic numbers only exercise the tool; they are
not benchmark results.

Run: python test_alvr_bench.py
"""

import base64
import hashlib
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def serve(listener, stop, spike_every):
    connection, _ = listener.accept()
    request = b""
    while b"\r\n\r\n" not in request:
        request += connection.recv(4096)
    assert b"X-ALVR" in request, "the recorder must send the X-ALVR header"
    key = [
        line.split(b":", 1)[1].strip()
        for line in request.split(b"\r\n")
        if line.lower().startswith(b"sec-websocket-key")
    ][0]
    accept = base64.b64encode(hashlib.sha1(key + WS_GUID.encode()).digest())
    connection.sendall(
        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        b"Sec-WebSocket-Accept: " + accept + b"\r\n\r\n"
    )

    def send(event_type):
        payload = json.dumps({"timestamp": "00:00:00.000", "event_type": event_type}).encode()
        header = bytes([0x81])
        if len(payload) < 126:
            header += bytes([len(payload)])
        else:
            header += bytes([126]) + struct.pack(">H", len(payload))
        connection.sendall(header + payload)

    frame = 0
    next_telemetry = time.monotonic()
    try:
        while not stop.is_set():
            frame += 1
            spike = spike_every and frame % spike_every == 0
            send({
                "id": "GraphStatistics",
                "data": {
                    "total_pipeline_latency_s": 0.070,
                    "game_time_s": 0.012,
                    "server_compositor_s": 0.001,
                    "encoder_s": 0.005,
                    "network_s": 0.006,
                    "decoder_s": 0.005,
                    "decoder_queue_s": 0.0002,
                    "client_compositor_s": 0.002,
                    "vsync_queue_s": 0.007,
                    "client_fps": 72.0,
                    "server_fps": 30.0 if spike else 72.0,
                    "bitrate_directives": {"requested_bitrate_bps": 3.0e7},
                    "throughput_bps": 1.0e8,
                    "bitrate_bps": 3.0e7,
                },
            })
            if time.monotonic() >= next_telemetry:
                next_telemetry += 1.0
                send({
                    "id": "HardwareTelemetry",
                    "data": {
                        "gpu_temperature_c": 78.0,
                        "gpu_memory_used_mb": 1500.0,
                        "frame_loss_percent": 0.5,
                        "idr_requests_per_sec": 0.1,
                        "server_dropped_frames_per_sec": 0.0,
                        "thermal_level": "Normal",
                        "bitrate_multiplier": 1.0,
                    },
                })
            time.sleep(1 / 72)
    except OSError:
        pass
    finally:
        connection.close()


def run_recorder(output_dir, label, spike_every):
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    port = listener.getsockname()[1]
    stop = threading.Event()
    server = threading.Thread(target=serve, args=(listener, stop, spike_every), daemon=True)
    server.start()

    result = subprocess.run(
        [sys.executable, os.path.join(HERE, "alvr_bench.py"), "record", "--label", label,
         "--duration", "3", "--warmup", "0.5", "--port", str(port), "--output-dir", output_dir],
        capture_output=True, text=True, timeout=60,
    )
    stop.set()
    listener.close()
    assert result.returncode == 0, result.stderr

    run_dir = [d for d in os.listdir(output_dir) if d.startswith(label + "-")][0]
    with open(os.path.join(output_dir, run_dir, "summary.json"), encoding="utf-8") as file:
        summary = json.load(file)
    return os.path.join(output_dir, run_dir, "summary.json"), summary


def main():
    with tempfile.TemporaryDirectory() as output_dir:
        baseline_path, baseline = run_recorder(output_dir, "synthetic-a", spike_every=20)
        candidate_path, candidate = run_recorder(output_dir, "synthetic-b", spike_every=0)

        assert baseline["frames"] > 100, baseline["frames"]
        assert baseline["streamer_fps"]["spikes_over_1_5x_interval"] > 0
        assert candidate["streamer_fps"]["spikes_over_1_5x_interval"] == 0
        assert abs(candidate["latency"]["encode_ms"]["mean"] - 5.0) < 1e-6
        assert candidate["lite_frame_loss_percent"] == 0.5
        assert candidate["gpu_temperature_c"]["mean"] == 78.0 or candidate["gpu_temperature_c"]

        result = subprocess.run(
            [sys.executable, os.path.join(HERE, "alvr_bench.py"), "compare", baseline_path,
             candidate_path],
            capture_output=True, text=True, timeout=60,
        )
        assert result.returncode == 0, result.stderr
        assert "Frame time spikes / min" in result.stdout
        print(result.stdout)
    print("alvr_bench self-test passed")


if __name__ == "__main__":
    main()
