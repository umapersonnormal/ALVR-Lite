use alvr_common::{DeviceMotion, LogEntry, LogSeverity, Pose, info};
use alvr_packets::{ButtonValue, FaceData};
use alvr_session::SessionConfig;
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::OnceLock, time::Duration};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct StatisticsSummary {
    pub video_packets_total: usize,
    pub video_packets_per_sec: usize,
    pub video_mbytes_total: usize,
    pub video_mbits_per_sec: f32,
    pub total_latency_ms: f32,
    pub network_latency_ms: f32,
    pub encode_latency_ms: f32,
    pub decode_latency_ms: f32,
    pub client_fps: u32,
    pub server_fps: u32,
    pub battery_hmd: u32,
    pub hmd_plugged: bool,
}

// Bitrate statistics minus the empirical output value
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BitrateDirectives {
    pub scaled_calculated_throughput_bps: Option<f32>,
    pub decoder_latency_limiter_bps: Option<f32>,
    pub network_latency_limiter_bps: Option<f32>,
    pub encoder_latency_limiter_bps: Option<f32>,
    pub manual_max_throughput_bps: Option<f32>,
    pub manual_min_throughput_bps: Option<f32>,
    // ALVR Lite: multiplier applied by the thermal/adaptive governor (None = 1.0)
    #[serde(default)]
    pub thermal_limiter_multiplier: Option<f32>,
    pub requested_bitrate_bps: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct GraphStatistics {
    pub total_pipeline_latency_s: f32,
    pub game_time_s: f32,
    pub server_compositor_s: f32,
    pub encoder_s: f32,
    pub network_s: f32,
    pub decoder_s: f32,
    pub decoder_queue_s: f32,
    pub client_compositor_s: f32,
    pub vsync_queue_s: f32,
    pub client_fps: f32,
    pub server_fps: f32,
    pub bitrate_directives: BitrateDirectives,
    pub throughput_bps: f32,
    pub bitrate_bps: f32,
}

/// ALVR Lite: thermal/adaptive governor level
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThermalLevel {
    #[default]
    Normal,
    Warm,
    Hot,
    Critical,
}

/// ALVR Lite: hardware telemetry and stream health, sent once per second by the server.
/// Every hardware field is optional: it is None when the platform or driver does not expose it.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct HardwareTelemetry {
    pub gpu_name: Option<String>,
    pub gpu_temperature_c: Option<f32>,
    pub gpu_slowdown_temperature_c: Option<f32>,
    pub gpu_utilization_percent: Option<f32>,
    pub gpu_memory_used_mb: Option<f32>,
    pub gpu_memory_total_mb: Option<f32>,
    pub gpu_power_w: Option<f32>,
    pub gpu_power_limit_w: Option<f32>,
    pub gpu_clock_mhz: Option<f32>,
    pub gpu_memory_clock_mhz: Option<f32>,
    pub gpu_thermal_throttling: Option<bool>,
    pub gpu_power_throttling: Option<bool>,

    pub cpu_temperature_c: Option<f32>,
    pub cpu_usage_percent: Option<f32>,
    #[serde(default)]
    pub cpu_max_core_usage_percent: Option<f32>,
    pub cpu_frequency_mhz: Option<f32>,
    pub ram_used_mb: Option<f32>,
    pub ram_total_mb: Option<f32>,
    pub server_process_ram_mb: Option<f32>,

    // Stream health over the last second
    pub frames_encoded_per_sec: f32,
    pub frames_acknowledged_per_sec: f32,
    pub frame_loss_percent: f32,
    pub idr_requests_per_sec: f32,
    pub server_dropped_frames_per_sec: f32,

    // Adaptive governor state
    pub thermal_level: ThermalLevel,
    pub bitrate_multiplier: f32,
    pub recommendation: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TrackingEvent {
    pub device_motions: Vec<(String, DeviceMotion)>,
    pub hand_skeletons: [Option<[Pose; 26]>; 2],
    pub face: FaceData,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ButtonEvent {
    pub path: String,
    pub value: ButtonValue,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HapticsEvent {
    pub path: String,
    pub duration: Duration,
    pub frequency: f32,
    pub amplitude: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct AdbEvent {
    pub download_progress: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "id", content = "data")]
pub enum EventType {
    Log(LogEntry),
    DebugGroup { group: String, message: String },
    Session(Box<SessionConfig>),
    StatisticsSummary(StatisticsSummary),
    GraphStatistics(GraphStatistics),
    HardwareTelemetry(Box<HardwareTelemetry>),
    Tracking(Box<TrackingEvent>),
    Buttons(Vec<ButtonEvent>),
    Haptics(HapticsEvent),
    DriversList(Vec<PathBuf>),
    ServerRequestsSelfRestart,
    Adb(AdbEvent),
    NewVersionFound { version: String, message: String },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Event {
    pub timestamp: String,
    pub event_type: EventType,
}

impl Event {
    pub fn event_type_string(&self) -> String {
        match &self.event_type {
            EventType::Log(entry) => match entry.severity {
                LogSeverity::Error => "ERROR".into(),
                LogSeverity::Warning => "WARNING".into(),
                LogSeverity::Info => "INFO".into(),
                LogSeverity::Debug => "DEBUG".into(),
            },
            EventType::DebugGroup { group, .. } => group.clone(),
            EventType::Session(_) => "SESSION".to_string(),
            EventType::StatisticsSummary(_) => "STATS".to_string(),
            EventType::GraphStatistics(_) => "GRAPH".to_string(),
            EventType::HardwareTelemetry(_) => "HW".to_string(),
            EventType::Tracking(_) => "TRACKING".to_string(),
            EventType::Buttons(_) => "BUTTONS".to_string(),
            EventType::Haptics(_) => "HAPTICS".to_string(),
            EventType::DriversList(_) => "DRV LIST".to_string(),
            EventType::ServerRequestsSelfRestart => "RESTART".to_string(),
            EventType::Adb(_) => "ADB".to_string(),
            EventType::NewVersionFound { .. } => "NEW VER".to_string(),
        }
    }

    pub fn message(&self) -> String {
        match &self.event_type {
            EventType::Log(log_entry) => log_entry.content.clone(),
            EventType::DebugGroup { message, .. } => message.clone(),
            EventType::Session(_) => "Updated".into(),
            EventType::StatisticsSummary(_)
            | EventType::GraphStatistics(_)
            | EventType::HardwareTelemetry(_) => "".into(),
            EventType::Tracking(tracking) => serde_json::to_string(tracking).unwrap(),
            EventType::Buttons(buttons) => serde_json::to_string(buttons).unwrap(),
            EventType::Haptics(haptics) => serde_json::to_string(haptics).unwrap(),
            EventType::DriversList(drivers) => serde_json::to_string(drivers).unwrap(),
            EventType::ServerRequestsSelfRestart => "Request for server restart".into(),
            EventType::Adb(adb) => serde_json::to_string(adb).unwrap(),
            EventType::NewVersionFound { version, .. } => version.clone(),
        }
    }
}

type EventSink = Box<dyn Fn(EventType) + Send + Sync>;

static HIGH_FREQUENCY_EVENT_SINK: OnceLock<EventSink> = OnceLock::new();

/// ALVR Lite: install a direct sink for high frequency events (per-frame statistics and
/// telemetry). Tracking/button/haptics events are opt-in debug logs and keep the normal path. Without a sink every event is serialized to JSON, passed through the logger,
/// parsed back from JSON by the logging backend, formatted again and written to the log output.
/// For per-frame events that work happened on the statistics thread while holding the statistics
/// lock, which the encoder and compositor callbacks also need.
/// High frequency events sent through the sink do not appear in the text log anymore.
pub fn set_high_frequency_event_sink(sink: EventSink) {
    HIGH_FREQUENCY_EVENT_SINK.set(sink).ok();
}

pub fn is_high_frequency_event(event_type: &EventType) -> bool {
    matches!(
        event_type,
        EventType::GraphStatistics(_)
            | EventType::StatisticsSummary(_)
            | EventType::HardwareTelemetry(_)
    )
}

pub fn send_event(event_type: EventType) {
    if is_high_frequency_event(&event_type)
        && let Some(sink) = HIGH_FREQUENCY_EVENT_SINK.get()
    {
        sink(event_type);
        return;
    }

    info!("{}", serde_json::to_string(&event_type).unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    // Run with: cargo test --release -p alvr_events -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_statistics_event_paths() {
        const ITERATIONS: u32 = 200_000;
        let event_type = EventType::GraphStatistics(GraphStatistics {
            total_pipeline_latency_s: 0.071,
            game_time_s: 0.012,
            server_compositor_s: 0.001,
            encoder_s: 0.004,
            network_s: 0.006,
            decoder_s: 0.005,
            decoder_queue_s: 0.0002,
            client_compositor_s: 0.002,
            vsync_queue_s: 0.007,
            client_fps: 72.0,
            server_fps: 71.9,
            bitrate_directives: BitrateDirectives::default(),
            throughput_bps: 1.0e8,
            bitrate_bps: 3.0e7,
        });

        // Upstream path: serialize for info!(), logging backend parses it back, builds the event,
        // formats the log line
        let start = Instant::now();
        for _ in 0..ITERATIONS {
            let message = serde_json::to_string(black_box(&event_type)).unwrap();
            let maybe_event = format!("{message}");
            let parsed: EventType = serde_json::from_str(&maybe_event).unwrap();
            let event = Event {
                timestamp: "12:00:00.000".into(),
                event_type: parsed,
            };
            let line = format!(
                "{} [{}] {}",
                event.timestamp,
                event.event_type_string(),
                event.message()
            );
            black_box((line, event));
        }
        let upstream = start.elapsed() / ITERATIONS;

        // ALVR Lite path: build the event directly
        let start = Instant::now();
        for _ in 0..ITERATIONS {
            let event = Event {
                timestamp: "12:00:00.000".into(),
                event_type: black_box(&event_type).clone(),
            };
            black_box(event);
        }
        let lite = start.elapsed() / ITERATIONS;

        println!(
            "GraphStatistics event: upstream {upstream:?}/event, ALVR Lite {lite:?}/event \
             (excluding the log write, which upstream also performs)"
        );
    }
}
