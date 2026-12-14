use crate::dashboard::{ServerRequest, theme::graph_colors};
use alvr_events::{GraphStatistics, HardwareTelemetry, StatisticsSummary, ThermalLevel};
use alvr_gui_common::theme;
use eframe::{
    egui::{
        Align2, Color32, CornerRadius, FontId, Frame, Grid, Painter, Rect, RichText, ScrollArea,
        Shape, Stroke, Ui, pos2, vec2,
    },
    emath::RectTransform,
    epaint::Pos2,
};
use statrs::statistics::{self, OrderStatistics};
use std::{collections::VecDeque, ops::RangeInclusive};

const GRAPH_HISTORY_SIZE: usize = 1000;
const UPPER_QUANTILE: f64 = 0.90;

fn draw_lines(painter: &Painter, points: Vec<Pos2>, color: Color32) {
    painter.add(Shape::line(points, Stroke::new(1.0, color)));
}

// Frames used for the live averages (about one second at 72 Hz)
const LIVE_AVERAGE_FRAMES: usize = 72;

fn format_optional(value: Option<f32>, unit: &str, decimals: usize) -> String {
    value.map_or_else(|| "n/a".into(), |v| format!("{v:.decimals$}{unit}"))
}

fn thermal_level_color(level: ThermalLevel) -> Color32 {
    match level {
        ThermalLevel::Normal => Color32::from_rgb(80, 200, 120),
        ThermalLevel::Warm => Color32::from_rgb(230, 200, 60),
        ThermalLevel::Hot => Color32::from_rgb(240, 140, 40),
        ThermalLevel::Critical => Color32::from_rgb(235, 70, 60),
    }
}

pub struct StatisticsTab {
    history: VecDeque<GraphStatistics>,
    last_statistics_summary: Option<StatisticsSummary>,
    last_hardware_telemetry: Option<HardwareTelemetry>,
}

impl StatisticsTab {
    pub fn new() -> Self {
        Self {
            history: vec![GraphStatistics::default(); GRAPH_HISTORY_SIZE]
                .into_iter()
                .collect(),
            last_statistics_summary: None,
            last_hardware_telemetry: None,
        }
    }

    pub fn update_hardware_telemetry(&mut self, telemetry: HardwareTelemetry) {
        self.last_hardware_telemetry = Some(telemetry);
    }

    pub fn update_statistics(&mut self, statistics: StatisticsSummary) {
        self.last_statistics_summary = Some(statistics);
    }

    pub fn update_graph_statistics(&mut self, statistics: GraphStatistics) {
        self.history.pop_front();
        self.history.push_back(statistics);
    }

    pub fn ui(&self, ui: &mut Ui) -> Option<ServerRequest> {
        if let Some(stats) = &self.last_statistics_summary {
            ScrollArea::new([false, true]).show(ui, |ui| {
                let available_width = ui.available_width();
                self.draw_live_monitor(ui);
                self.draw_latency_graph(ui, available_width);
                self.draw_fps_graph(ui, available_width);
                self.draw_bitrate_graph(ui, available_width);
                self.draw_statistics_overview(ui, stats);
            });
        } else {
            ui.heading(
                "No statistics available. 
            Start SteamVR and connect to a device to gather statistics.",
            );

            if self.last_hardware_telemetry.is_some() {
                ScrollArea::new([false, true]).show(ui, |ui| self.draw_live_monitor(ui));
            }
        }

        None
    }

    fn draw_graph(
        &self,
        ui: &mut Ui,
        available_width: f32,
        title: &str,
        data_range: RangeInclusive<f32>,
        graph_content: impl FnOnce(&Painter, RectTransform),
        tooltip_content: impl FnOnce(&mut Ui, &GraphStatistics),
    ) {
        ui.add_space(10.0);
        ui.label(RichText::new(title).size(20.0));

        let canvas_response = Frame::canvas(ui.style()).show(ui, |ui| {
            // ALVR Lite: 4 refreshes per second are enough to read the graphs; repainting at the
            // monitor refresh rate cost CPU/GPU time while playing
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
            let size = available_width * vec2(1.0, 0.2);

            let (_id, canvas_rect) = ui.allocate_space(size);

            let max = *data_range.end();
            let min = *data_range.start();
            let data_rect = Rect::from_x_y_ranges(0.0..=GRAPH_HISTORY_SIZE as f32, max..=min);
            let to_screen = RectTransform::from_to(data_rect, canvas_rect);

            let painter = ui.painter().with_clip_rect(canvas_rect);

            if max == min {
                // Drawing using a 0 sized rectangle causes a crash
                return data_rect;
            }

            graph_content(&painter, to_screen);

            ui.painter().text(
                to_screen * pos2(0.0, min),
                Align2::LEFT_BOTTOM,
                format!("{min:.0}"),
                FontId::monospace(20.0),
                Color32::GRAY,
            );
            ui.painter().text(
                to_screen * pos2(0.0, max),
                Align2::LEFT_TOP,
                format!("{max:.0}"),
                FontId::monospace(20.0),
                Color32::GRAY,
            );

            data_rect
        });

        if let Some(pos) = canvas_response.response.hover_pos() {
            let graph_pos =
                RectTransform::from_to(canvas_response.response.rect, canvas_response.inner) * pos;
            let history_index = (graph_pos.x as usize).clamp(0, GRAPH_HISTORY_SIZE - 1);

            canvas_response
                .response
                .on_hover_ui_at_pointer(|ui| tooltip_content(ui, &self.history[history_index]));
        }
    }

    fn draw_latency_graph(&self, ui: &mut Ui, available_width: f32) {
        let mut data = statistics::Data::new(
            self.history
                .iter()
                .map(|stats| stats.total_pipeline_latency_s as f64)
                .collect::<Vec<_>>(),
        );

        self.draw_graph(
            ui,
            available_width,
            "Latency",
            0.0..=(data.quantile(UPPER_QUANTILE) * 1.2) as f32 * 1000.0,
            |painter, to_screen_trans| {
                for i in 0..GRAPH_HISTORY_SIZE {
                    let stats = &self.history[i];
                    let mut offset = 0.0;
                    for (value, color) in &[
                        (stats.game_time_s, graph_colors::RENDER_EXTERNAL),
                        (stats.server_compositor_s, graph_colors::RENDER),
                        (stats.encoder_s, graph_colors::TRANSCODE),
                        (stats.network_s, graph_colors::NETWORK),
                        (stats.decoder_s, graph_colors::TRANSCODE),
                        (stats.decoder_queue_s, graph_colors::IDLE),
                        (stats.client_compositor_s, graph_colors::RENDER),
                        (stats.vsync_queue_s, graph_colors::RENDER_EXTERNAL),
                    ] {
                        painter.rect_filled(
                            Rect {
                                min: to_screen_trans * pos2(i as f32, offset + value * 1000.0),
                                max: to_screen_trans * pos2(i as f32 + 2.0, offset),
                            },
                            CornerRadius::ZERO,
                            *color,
                        );
                        offset += value * 1000.0;
                    }
                }
            },
            |ui, stats| {
                use graph_colors::*;

                Grid::new("latency_tooltip").num_columns(2).show(ui, |ui| {
                    fn label(ui: &mut Ui, text: &str, value_s: f32, color: Color32) {
                        ui.colored_label(color, text);
                        ui.colored_label(color, format!("{:.2}ms", value_s * 1000.0));
                        ui.end_row();
                    }

                    let transmission_total_latency_s = stats.server_compositor_s
                        + stats.encoder_s
                        + stats.network_s
                        + stats.decoder_s
                        + stats.decoder_queue_s
                        + stats.client_compositor_s;

                    label(
                        ui,
                        "Motion to Photon Latency",
                        stats.total_pipeline_latency_s,
                        theme::FG,
                    );
                    label(ui, "ALVR Latency", transmission_total_latency_s, theme::FG);
                    label(
                        ui,
                        "Client System (not ALVR latency)",
                        stats.vsync_queue_s,
                        RENDER_EXTERNAL_LABEL,
                    );
                    label(
                        ui,
                        "Client App Compositor",
                        stats.client_compositor_s,
                        RENDER,
                    );
                    label(ui, "Frame Buffering", stats.decoder_queue_s, IDLE);
                    label(ui, "Decode", stats.decoder_s, TRANSCODE);
                    label(ui, "Network", stats.network_s, NETWORK);
                    label(ui, "Encode", stats.encoder_s, TRANSCODE);
                    label(ui, "Streamer Compositor", stats.server_compositor_s, RENDER);
                    label(
                        ui,
                        "Game Render (not ALVR latency)",
                        stats.game_time_s,
                        RENDER_EXTERNAL_LABEL,
                    );
                });
            },
        );
    }

    fn draw_fps_graph(&self, ui: &mut Ui, available_width: f32) {
        let mut data = statistics::Data::new(
            self.history
                .iter()
                .map(|stats| stats.client_fps)
                .chain(self.history.iter().map(|stats| stats.server_fps))
                .map(|v| v as f64)
                .collect::<Vec<_>>(),
        );
        let upper_quantile = data.quantile(UPPER_QUANTILE);
        let lower_quantile = data.quantile(1.0 - UPPER_QUANTILE);

        let max = upper_quantile + (upper_quantile - lower_quantile);
        let min = f64::max(0.0, lower_quantile - (upper_quantile - lower_quantile));

        self.draw_graph(
            ui,
            available_width,
            "Framerate",
            min as f32..=max as f32,
            |painter, to_screen_trans| {
                let (server_fps_points, client_fps_points) = (0..GRAPH_HISTORY_SIZE)
                    .map(|i| {
                        (
                            to_screen_trans * pos2(i as f32, self.history[i].server_fps),
                            to_screen_trans * pos2(i as f32, self.history[i].client_fps),
                        )
                    })
                    .unzip();

                draw_lines(painter, server_fps_points, graph_colors::SERVER_FPS);
                draw_lines(painter, client_fps_points, graph_colors::CLIENT_FPS);
            },
            |ui, stats| {
                Grid::new("fps_tooltip").num_columns(2).show(ui, |ui| {
                    fn label(ui: &mut Ui, text: &str, value: f32, color: Color32) {
                        ui.colored_label(color, text);
                        ui.colored_label(color, format!("{value:.2}Hz"));
                        ui.end_row();
                    }

                    label(ui, "Server FPS", stats.server_fps, graph_colors::SERVER_FPS);
                    label(ui, "Client FPS", stats.client_fps, graph_colors::CLIENT_FPS);
                });
            },
        );
    }

    fn draw_bitrate_graph(&self, ui: &mut Ui, available_width: f32) {
        let mut data = statistics::Data::new(
            self.history
                .iter()
                .map(|stats| stats.throughput_bps as f64)
                .collect::<Vec<_>>(),
        );

        self.draw_graph(
            ui,
            available_width,
            "Bitrate and Throughput",
            0.0..=(data.quantile(UPPER_QUANTILE) * 1.2) as f32 / 1e6,
            |painter, to_screen_trans| {
                let mut scaled_calculated = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut decoder_latency_limiter = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut network_latency_limiter = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut encoder_latency_limiter = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut max_throughput = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut min_throughput = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut requested_bitrate = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut recorded_throughput = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                let mut recorded_bitrate = Vec::with_capacity(GRAPH_HISTORY_SIZE);
                for i in 0..GRAPH_HISTORY_SIZE {
                    let d = &self.history[i].bitrate_directives;

                    if let Some(value) = d.scaled_calculated_throughput_bps {
                        scaled_calculated.push(to_screen_trans * pos2(i as f32, value / 1e6))
                    }
                    if let Some(value) = d.decoder_latency_limiter_bps {
                        decoder_latency_limiter.push(to_screen_trans * pos2(i as f32, value / 1e6))
                    }
                    if let Some(value) = d.network_latency_limiter_bps {
                        network_latency_limiter.push(to_screen_trans * pos2(i as f32, value / 1e6))
                    }
                    if let Some(value) = d.encoder_latency_limiter_bps {
                        encoder_latency_limiter.push(to_screen_trans * pos2(i as f32, value / 1e6))
                    }
                    if let Some(value) = d.manual_max_throughput_bps {
                        max_throughput.push(to_screen_trans * pos2(i as f32, value / 1e6))
                    }
                    if let Some(value) = d.manual_min_throughput_bps {
                        min_throughput.push(to_screen_trans * pos2(i as f32, value / 1e6))
                    }
                    requested_bitrate
                        .push(to_screen_trans * pos2(i as f32, d.requested_bitrate_bps / 1e6));
                    recorded_throughput.push(
                        to_screen_trans * pos2(i as f32, self.history[i].throughput_bps / 1e6),
                    );
                    recorded_bitrate
                        .push(to_screen_trans * pos2(i as f32, self.history[i].bitrate_bps / 1e6));
                }

                draw_lines(
                    painter,
                    scaled_calculated,
                    graph_colors::INITIAL_CALCULATED_THROUGHPUT,
                );
                draw_lines(
                    painter,
                    encoder_latency_limiter,
                    graph_colors::ENCODER_DECODER_LATENCY_LIMITER,
                );
                draw_lines(
                    painter,
                    network_latency_limiter,
                    graph_colors::NETWORK_LATENCY_LIMITER,
                );
                draw_lines(
                    painter,
                    decoder_latency_limiter,
                    graph_colors::ENCODER_DECODER_LATENCY_LIMITER,
                );
                draw_lines(
                    painter,
                    max_throughput,
                    graph_colors::MIN_MAX_LATENCY_THROUGHPUT,
                );
                draw_lines(
                    painter,
                    min_throughput,
                    graph_colors::MIN_MAX_LATENCY_THROUGHPUT,
                );
                draw_lines(painter, requested_bitrate, graph_colors::REQUESTED_BITRATE);
                draw_lines(
                    painter,
                    recorded_throughput,
                    graph_colors::RECORDED_THROUGHPUT,
                );
                draw_lines(painter, recorded_bitrate, theme::FG);
            },
            |ui, stats| {
                Grid::new("bitrate_tooltip").num_columns(2).show(ui, |ui| {
                    fn maybe_label(
                        ui: &mut Ui,
                        text: &str,
                        maybe_value_bps: Option<f32>,
                        color: Color32,
                    ) {
                        if let Some(value) = maybe_value_bps {
                            ui.colored_label(color, text);
                            ui.colored_label(color, format!("{:.2} Mbps", value / 1e6));
                            ui.end_row();
                        }
                    }

                    let td = &stats.bitrate_directives;

                    maybe_label(
                        ui,
                        "Initial calculated throughput",
                        td.scaled_calculated_throughput_bps,
                        graph_colors::INITIAL_CALCULATED_THROUGHPUT,
                    );
                    maybe_label(
                        ui,
                        "Encoder latency limiter",
                        td.encoder_latency_limiter_bps,
                        graph_colors::ENCODER_DECODER_LATENCY_LIMITER,
                    );
                    maybe_label(
                        ui,
                        "Network latency limiter",
                        td.network_latency_limiter_bps,
                        graph_colors::NETWORK_LATENCY_LIMITER,
                    );
                    maybe_label(
                        ui,
                        "Decoder latency limiter",
                        td.decoder_latency_limiter_bps
                            .filter(|l| *l < stats.throughput_bps),
                        graph_colors::ENCODER_DECODER_LATENCY_LIMITER,
                    );
                    maybe_label(
                        ui,
                        "Manual max throughput",
                        td.manual_max_throughput_bps,
                        graph_colors::MIN_MAX_LATENCY_THROUGHPUT,
                    );
                    maybe_label(
                        ui,
                        "Manual min throughput",
                        td.manual_min_throughput_bps,
                        graph_colors::MIN_MAX_LATENCY_THROUGHPUT,
                    );
                    maybe_label(
                        ui,
                        "Requested bitrate",
                        Some(td.requested_bitrate_bps),
                        graph_colors::REQUESTED_BITRATE,
                    );
                    maybe_label(
                        ui,
                        "Recorded throughput",
                        Some(stats.throughput_bps),
                        graph_colors::RECORDED_THROUGHPUT,
                    );
                    maybe_label(
                        ui,
                        "Recorded bitrate",
                        Some(stats.bitrate_bps),
                        graph_colors::RECORDED_BITRATE,
                    );
                });

                ui.small("Note: throughput is the peak bitrate, packet_size/network_latency.");
            },
        )
    }

    /// ALVR Lite: compact real time panel with stream timings, stream health and hardware
    /// telemetry.
    fn draw_live_monitor(&self, ui: &mut Ui) {
        ui.add_space(10.0);
        ui.label(RichText::new("Live monitor").size(20.0));

        let recent = self
            .history
            .iter()
            .rev()
            .take(LIVE_AVERAGE_FRAMES)
            .filter(|s| s.server_fps > 0.0)
            .collect::<Vec<_>>();
        let average = |f: &dyn Fn(&GraphStatistics) -> f32| {
            (!recent.is_empty())
                .then(|| recent.iter().map(|s| f(s)).sum::<f32>() / recent.len() as f32)
        };
        let server_fps_one_percent_low = {
            let mut data = statistics::Data::new(
                self.history
                    .iter()
                    .filter(|s| s.server_fps > 0.0)
                    .map(|s| s.server_fps as f64)
                    .collect::<Vec<_>>(),
            );
            (data.len() > 10).then(|| data.quantile(0.01) as f32)
        };

        let telemetry = self.last_hardware_telemetry.as_ref();

        Grid::new("live_monitor")
            .num_columns(4)
            .striped(true)
            .spacing([24.0, 4.0])
            .show(ui, |ui| {
                ui.label("Streamer FPS (avg / 1% low)");
                ui.label(format!(
                    "{} / {}",
                    format_optional(average(&|s| s.server_fps), "", 1),
                    format_optional(server_fps_one_percent_low, "", 1)
                ));
                ui.label("Headset FPS");
                ui.label(format_optional(average(&|s| s.client_fps), "", 1));
                ui.end_row();

                ui.label("Game render (incl. wait)");
                ui.label(format_optional(
                    average(&|s| s.game_time_s * 1000.0),
                    " ms",
                    2,
                ));
                ui.label("Total latency");
                ui.label(format_optional(
                    average(&|s| s.total_pipeline_latency_s * 1000.0),
                    " ms",
                    1,
                ));
                ui.end_row();

                ui.label("Encode");
                ui.label(format_optional(
                    average(&|s| s.encoder_s * 1000.0),
                    " ms",
                    2,
                ));
                ui.label("Network");
                ui.label(format_optional(
                    average(&|s| s.network_s * 1000.0),
                    " ms",
                    2,
                ));
                ui.end_row();

                ui.label("Decode");
                ui.label(format_optional(
                    average(&|s| s.decoder_s * 1000.0),
                    " ms",
                    2,
                ));
                ui.label("Bitrate");
                ui.label(format_optional(
                    average(&|s| s.bitrate_directives.requested_bitrate_bps / 1e6),
                    " Mbps",
                    1,
                ));
                ui.end_row();

                if let Some(t) = telemetry {
                    ui.label("Frame loss");
                    ui.label(format!(
                        "{:.1}% ({:.1} IDR req/s, {:.1} server drops/s)",
                        t.frame_loss_percent,
                        t.idr_requests_per_sec,
                        t.server_dropped_frames_per_sec
                    ));
                    ui.label("Governor");
                    ui.label(
                        RichText::new(format!(
                            "{:?} (bitrate x{:.2})",
                            t.thermal_level, t.bitrate_multiplier
                        ))
                        .color(thermal_level_color(t.thermal_level)),
                    );
                    ui.end_row();

                    ui.label("GPU temperature");
                    ui.label(format!(
                        "{} (slowdown at {})",
                        format_optional(t.gpu_temperature_c, " °C", 0),
                        format_optional(t.gpu_slowdown_temperature_c, " °C", 0)
                    ));
                    ui.label("GPU usage / clock");
                    ui.label(format!(
                        "{} / {}",
                        format_optional(t.gpu_utilization_percent, "%", 0),
                        format_optional(t.gpu_clock_mhz, " MHz", 0)
                    ));
                    ui.end_row();

                    ui.label("VRAM");
                    ui.label(format!(
                        "{} / {}",
                        format_optional(t.gpu_memory_used_mb, " MB", 0),
                        format_optional(t.gpu_memory_total_mb, " MB", 0)
                    ));
                    ui.label("GPU power");
                    ui.label(format!(
                        "{} (limit {})",
                        format_optional(t.gpu_power_w, " W", 1),
                        format_optional(t.gpu_power_limit_w, " W", 0)
                    ));
                    ui.end_row();

                    ui.label("GPU throttling");
                    ui.label(match (t.gpu_thermal_throttling, t.gpu_power_throttling) {
                        (None, None) => "n/a".to_string(),
                        (thermal, power) => format!(
                            "thermal: {}, power: {}",
                            thermal.map_or("n/a", |v| if v { "YES" } else { "no" }),
                            power.map_or("n/a", |v| if v { "YES" } else { "no" })
                        ),
                    });
                    ui.label("CPU temperature");
                    ui.label(format_optional(t.cpu_temperature_c, " °C", 0));
                    ui.end_row();

                    ui.label("CPU usage (avg / busiest core) / clock");
                    ui.label(format!(
                        "{} / {} / {}",
                        format_optional(t.cpu_usage_percent, "%", 0),
                        format_optional(t.cpu_max_core_usage_percent, "%", 0),
                        format_optional(t.cpu_frequency_mhz, " MHz", 0)
                    ));
                    ui.label("RAM (system / streamer)");
                    ui.label(format!(
                        "{} of {} / {}",
                        format_optional(t.ram_used_mb, " MB", 0),
                        format_optional(t.ram_total_mb, " MB", 0),
                        format_optional(t.server_process_ram_mb, " MB", 0)
                    ));
                    ui.end_row();
                }
            });

        if let Some(name) = telemetry.and_then(|t| t.gpu_name.as_ref()) {
            ui.label(RichText::new(format!("GPU: {name}")).weak());
        }

        if let Some(recommendation) = telemetry.and_then(|t| t.recommendation.as_ref()) {
            ui.label(RichText::new(recommendation).color(Color32::from_rgb(240, 140, 40)));
        }
    }

    fn draw_statistics_overview(&self, ui: &mut Ui, statistics: &StatisticsSummary) {
        ui.add_space(10.0);

        ui.columns(2, |ui| {
            ui[0].label("Total packets:");
            ui[1].label(format!(
                "{} packets ({} packets/s)",
                statistics.video_packets_total, statistics.video_packets_per_sec
            ));

            ui[0].label("Total sent:");
            ui[1].label(format!("{} MB", statistics.video_mbytes_total));

            ui[0].label("Bitrate:");
            ui[1].label(format!("{:.1} Mbps", statistics.video_mbits_per_sec));

            ui[0].label("Total latency:");
            ui[1].label(format!("{:.0} ms", statistics.total_latency_ms));

            ui[0].label("Encoder latency:");
            ui[1].label(format!("{:.2} ms", statistics.encode_latency_ms));

            ui[0].label("Transport latency:");
            ui[1].label(format!("{:.2} ms", statistics.network_latency_ms));

            ui[0].label("Decoder latency:");
            ui[1].label(format!("{:.2} ms", statistics.decode_latency_ms));

            ui[0].label("Client FPS:");
            ui[1].label(format!("{} FPS", statistics.client_fps));

            ui[0].label("Streamer FPS:");
            ui[1].label(format!("{} FPS", statistics.server_fps));

            ui[0].label("Headset battery");
            ui[1].label(format!(
                "{}% ({})",
                statistics.battery_hmd,
                if statistics.hmd_plugged {
                    "plugged"
                } else {
                    "unplugged"
                }
            ));
        });
    }
}
