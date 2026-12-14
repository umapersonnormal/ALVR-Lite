use super::schema::{
    HigherOrderChoiceOption, HigherOrderChoiceSchema, PresetModifier, PresetSchemaNode,
};
use crate::dashboard::components::presets::schema::PresetModifierOperation;
use settings_schema::ChoiceControlType;
use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
};

fn string_modifier(target_path: &str, value: &str) -> PresetModifier {
    PresetModifier {
        target_path: target_path.into(),
        operation: PresetModifierOperation::Assign(serde_json::Value::String(value.into())),
    }
}
fn num_modifier(target_path: &str, value: &str) -> PresetModifier {
    PresetModifier {
        target_path: target_path.into(),
        operation: PresetModifierOperation::Assign(serde_json::Value::Number(
            serde_json::Number::from_str(value).unwrap(),
        )),
    }
}
fn bool_modifier(target_path: &str, value: bool) -> PresetModifier {
    PresetModifier {
        target_path: target_path.into(),
        operation: PresetModifierOperation::Assign(serde_json::Value::Bool(value)),
    }
}

struct PerformanceProfile {
    name: &'static str,
    // Per-eye width, used for both the game render (emulated headset) and the encoded stream
    view_width: u32,
    codec: &'static str,
    // (center size x/y, edge ratio x/y)
    foveation: ([f32; 2], [f32; 2]),
    max_bitrate_mbps: u64,
    // AMF/VAAPI/VPL quality preset and NVENC preset
    encoder_preset: (&'static str, &'static str),
    // Snapdragon GSR upscaling on the headset: sharper image for free on the PC side
    headset_upscale_factor: Option<f32>,
    // Maximum controller extrapolation; None = upstream behavior
    max_controller_prediction_ms: Option<u64>,
    disable_extra_tracking: bool,
}

const FOVEATION_STRONG: ([f32; 2], [f32; 2]) = ([0.45, 0.40], [4.0, 5.0]);
const FOVEATION_MEDIUM: ([f32; 2], [f32; 2]) = ([0.66, 0.60], [6.0, 6.0]);
const FOVEATION_LIGHT: ([f32; 2], [f32; 2]) = ([0.80, 0.80], [8.0, 8.0]);

// The render resolution is what costs framerate on a GeForce MX350. Image clarity is improved
// with things that are (almost) free for the PC when the video is hardware encoded: bitrate,
// lighter foveation, upscaling and sharpening on the headset.
const PERFORMANCE_PROFILES: [PerformanceProfile; 4] = [
    PerformanceProfile {
        name: "Ultra Performance",
        view_width: 1280,
        codec: "H264",
        // Strong foveation keeps this profile usable even if the video ends up CPU encoded
        foveation: FOVEATION_STRONG,
        max_bitrate_mbps: 40,
        encoder_preset: ("Speed", "P1"),
        headset_upscale_factor: Some(1.5),
        max_controller_prediction_ms: Some(50),
        disable_extra_tracking: true,
    },
    PerformanceProfile {
        name: "Performance",
        view_width: 1536,
        codec: "H264",
        foveation: FOVEATION_MEDIUM,
        max_bitrate_mbps: 70,
        encoder_preset: ("Speed", "P1"),
        headset_upscale_factor: Some(1.3),
        max_controller_prediction_ms: Some(50),
        disable_extra_tracking: false,
    },
    PerformanceProfile {
        name: "Balanced",
        view_width: 1856,
        codec: "Hevc",
        foveation: FOVEATION_LIGHT,
        max_bitrate_mbps: 90,
        encoder_preset: ("Speed", "P1"),
        headset_upscale_factor: None,
        max_controller_prediction_ms: Some(60),
        disable_extra_tracking: false,
    },
    PerformanceProfile {
        name: "Quality",
        view_width: 2144,
        codec: "Hevc",
        foveation: FOVEATION_LIGHT,
        max_bitrate_mbps: 100,
        encoder_preset: ("Balanced", "P3"),
        headset_upscale_factor: None,
        max_controller_prediction_ms: None,
        disable_extra_tracking: false,
    },
];

/// ALVR Lite: one-click performance profiles. "Custom" applies nothing and is shown whenever the
/// current settings do not match any profile.
pub fn performance_profile_schema() -> PresetSchemaNode {
    const VIDEO: &str = "session_settings.video";
    const CONTROLLERS: &str = "session_settings.headset.controllers.content";
    const HEADSET: &str = "session_settings.headset";

    let mut options = PERFORMANCE_PROFILES
        .iter()
        .map(|profile| {
            let width = profile.view_width.to_string();
            let ([center_x, center_y], [edge_x, edge_y]) = profile.foveation;

            let mut modifiers = vec![
                // Resolution (game render + stream)
                string_modifier(
                    &format!("{VIDEO}.transcoding_view_resolution.variant"),
                    "Absolute",
                ),
                num_modifier(
                    &format!("{VIDEO}.transcoding_view_resolution.Absolute.width"),
                    &width,
                ),
                bool_modifier(
                    &format!("{VIDEO}.transcoding_view_resolution.Absolute.height.set"),
                    false,
                ),
                string_modifier(
                    &format!("{VIDEO}.emulated_headset_view_resolution.variant"),
                    "Absolute",
                ),
                num_modifier(
                    &format!("{VIDEO}.emulated_headset_view_resolution.Absolute.width"),
                    &width,
                ),
                bool_modifier(
                    &format!("{VIDEO}.emulated_headset_view_resolution.Absolute.height.set"),
                    false,
                ),
                num_modifier(&format!("{VIDEO}.preferred_fps"), "72.0"),
                // Codec and encoder
                string_modifier(&format!("{VIDEO}.preferred_codec.variant"), profile.codec),
                string_modifier(
                    &format!("{VIDEO}.encoder_config.quality_preset.variant"),
                    profile.encoder_preset.0,
                ),
                string_modifier(
                    &format!("{VIDEO}.encoder_config.nvenc.quality_preset.variant"),
                    profile.encoder_preset.1,
                ),
                string_modifier(
                    &format!("{VIDEO}.encoder_config.entropy_coding.variant"),
                    "Cavlc",
                ),
                string_modifier(
                    &format!("{VIDEO}.encoder_config.rate_control_mode.variant"),
                    "Cbr",
                ),
                // 10 bit and HDR (float16 composition) cost VRAM and bandwidth
                bool_modifier(&format!("{VIDEO}.encoder_config.use_10bit.set"), true),
                bool_modifier(&format!("{VIDEO}.encoder_config.use_10bit.content"), false),
                bool_modifier(&format!("{VIDEO}.encoder_config.hdr.enable.set"), true),
                bool_modifier(&format!("{VIDEO}.encoder_config.hdr.enable.content"), false),
                // Server side color correction is a full screen GPU pass
                bool_modifier(&format!("{VIDEO}.color_correction.enabled"), false),
                // Foveated encoding
                bool_modifier(&format!("{VIDEO}.foveated_encoding.enabled"), true),
                num_modifier(
                    &format!("{VIDEO}.foveated_encoding.content.center_size.content[0]"),
                    &center_x.to_string(),
                ),
                num_modifier(
                    &format!("{VIDEO}.foveated_encoding.content.center_size.content[1]"),
                    &center_y.to_string(),
                ),
                num_modifier(
                    &format!("{VIDEO}.foveated_encoding.content.edge_ratio.content[0]"),
                    &edge_x.to_string(),
                ),
                num_modifier(
                    &format!("{VIDEO}.foveated_encoding.content.edge_ratio.content[1]"),
                    &edge_y.to_string(),
                ),
                // Adaptive bitrate with a ceiling
                string_modifier(&format!("{VIDEO}.bitrate.mode.variant"), "Adaptive"),
                bool_modifier(
                    &format!("{VIDEO}.bitrate.mode.Adaptive.max_throughput_mbps.enabled"),
                    true,
                ),
                num_modifier(
                    &format!("{VIDEO}.bitrate.mode.Adaptive.max_throughput_mbps.content"),
                    &profile.max_bitrate_mbps.to_string(),
                ),
                bool_modifier(
                    &format!("{VIDEO}.bitrate.mode.Adaptive.min_throughput_mbps.enabled"),
                    true,
                ),
                num_modifier(
                    &format!("{VIDEO}.bitrate.mode.Adaptive.min_throughput_mbps.content"),
                    "10",
                ),
                // Headset-side processing is free for the PC. GSR already sharpens edges, so the
                // runtime sharpening filter is not stacked on top of it.
                bool_modifier(
                    &format!("{VIDEO}.clientside_post_processing.enabled"),
                    false,
                ),
                bool_modifier(
                    &format!("{VIDEO}.upscaling.enabled"),
                    profile.headset_upscale_factor.is_some(),
                ),
                // Thermal governor
                bool_modifier(&format!("{VIDEO}.adaptive_governor.enabled"), true),
                // Controller prediction
                num_modifier(&format!("{CONTROLLERS}.prediction_scale"), "1.0"),
                bool_modifier(
                    &format!("{CONTROLLERS}.max_prediction_ms.enabled"),
                    profile.max_controller_prediction_ms.is_some(),
                ),
            ];

            if let Some(factor) = profile.headset_upscale_factor {
                modifiers.push(num_modifier(
                    &format!("{VIDEO}.upscaling.content.upscale_factor"),
                    &factor.to_string(),
                ));
                modifiers.push(bool_modifier(
                    &format!("{VIDEO}.upscaling.content.edge_direction"),
                    true,
                ));
            }

            if let Some(max_ms) = profile.max_controller_prediction_ms {
                modifiers.push(num_modifier(
                    &format!("{CONTROLLERS}.max_prediction_ms.content"),
                    &max_ms.to_string(),
                ));
            }

            if profile.disable_extra_tracking {
                for feature in [
                    "face_tracking",
                    "body_tracking",
                    "vmc",
                    "multimodal_tracking",
                ] {
                    modifiers.push(bool_modifier(
                        &format!("{HEADSET}.{feature}.enabled"),
                        false,
                    ));
                }
            }

            HigherOrderChoiceOption {
                display_name: profile.name.into(),
                modifiers,
                content: None,
            }
        })
        .collect::<Vec<_>>();

    options.push(HigherOrderChoiceOption {
        display_name: "Custom".into(),
        modifiers: vec![],
        content: None,
    });

    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Performance profile".into(),
        strings: [(
            "help".into(),
            "ALVR Lite profiles for low-end GPUs (tuned for GeForce MX350-class laptops + Quest 3 at 72 Hz).
The game render resolution is what costs framerate; clarity comes from things that are almost free
for the PC when the video is hardware encoded (bitrate, lighter foveation, headset upscaling).
Ultra Performance: 1280 px per eye, strong foveation, 40 Mbps, 1.5x upscaling on the headset.
Performance: 1536 px, medium foveation, 70 Mbps, 1.3x upscaling. Balanced: 1856 px, HEVC.
Quality: 2144 px (upstream default), HEVC.
Custom: shown when the settings were changed manually; selecting it changes nothing.
Lower the in-game graphics settings too."
                .into(),
        )]
        .into_iter()
        .collect(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options,
        default_option_display_name: "Custom".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

pub fn resolution_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Resolution".into(),
        strings: [(
            "help".into(),
            "Choosing too high resolution (commonly 'High (width: 5184)') may result in high latency or black screen.".into(),
        )]
        .into_iter()
        .collect(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options: [
            ("Ultra Low (width: 2560)", "1280"),
            ("Very Low (width: 3072)", "1536"),
            ("Low (width: 3712)", "1856"),
            ("Medium (width: 4288)", "2144"),
            ("High (width: 5184)", "2592"),
            ("Ultra (width: 5632)", "2816"),
            ("Extreme (width: 6080)", "3040"),
        ]
        .into_iter()
        .map(|(key, value)| HigherOrderChoiceOption {
            display_name: key.into(),
            modifiers: [
                string_modifier(
                    "session_settings.video.transcoding_view_resolution.variant",
                    "Absolute",
                ),
                num_modifier(
                    "session_settings.video.transcoding_view_resolution.Absolute.width",
                    value,
                ),
                bool_modifier(
                    "session_settings.video.transcoding_view_resolution.Absolute.height.set",
                    false,
                ),
                string_modifier(
                    "session_settings.video.emulated_headset_view_resolution.variant",
                    "Absolute",
                ),
                num_modifier(
                    "session_settings.video.emulated_headset_view_resolution.Absolute.width",
                    value,
                ),
                bool_modifier(
                    "session_settings.video.emulated_headset_view_resolution.Absolute.height.set",
                    false,
                ),
            ]
            .into_iter()
            .collect(),
            content: None,
        })
        .collect(),
        default_option_display_name: "Medium (width: 4288)".into(),
        gui: ChoiceControlType::Dropdown,
    })
}

pub fn framerate_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Preferred framerate".into(),
        strings: HashMap::new(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options: [60, 72, 80, 90, 120]
            .into_iter()
            .map(|framerate| HigherOrderChoiceOption {
                display_name: format!("{framerate}Hz"),
                modifiers: [num_modifier(
                    "session_settings.video.preferred_fps",
                    &format!("{:?}", framerate as f32),
                )]
                .into_iter()
                .collect(),
                content: None,
            })
            .collect(),
        default_option_display_name: "72Hz".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

pub fn codec_preset_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Codec preset".into(),
        strings: [
            (
            "notice".into(),
            "AV1 encoding is only supported on RDNA3, Ada Lovelace, Intel ARC or newer GPUs (AMD RX 7xxx+ , NVIDIA RTX 40xx+, Intel ARC)
and on headsets that have XR2 Gen 2 onboard (Quest 3, Pico 4 Ultra).\n
H264 encoding is currently NOT supported on Intel ARC GPUs on Windows."
                .into(),
            ),
        ]
        .into_iter()
        .collect(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options: [("H264", "H264"), ("HEVC", "Hevc"), ("AV1", "AV1")]
            .into_iter()
            .map(|(key, val_codec)| HigherOrderChoiceOption {
                display_name: key.into(),
                modifiers: [string_modifier(
                    "session_settings.video.preferred_codec.variant",
                    val_codec,
                )]
                .into_iter()
                .collect(),
                content: None,
            })
            .collect(),
        default_option_display_name: "H264".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

pub fn encoder_preset_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Encoder preset".into(),
        strings: [(
            "help".into(),
            "Selecting a quality too high may result in stuttering or still image!".into(),
        )]
        .into_iter()
        .collect(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options: [
            ("Speed", "Speed", "P1"),
            ("Balanced", "Balanced", "P3"),
            ("Quality", "Quality", "P5"),
        ]
        .into_iter()
        .map(|(key, val_amd, val_nv)| HigherOrderChoiceOption {
            display_name: key.into(),
            modifiers: [
                string_modifier(
                    "session_settings.video.encoder_config.nvenc.quality_preset.variant",
                    val_nv,
                ),
                string_modifier(
                    "session_settings.video.encoder_config.quality_preset.variant",
                    val_amd,
                ),
            ]
            .into_iter()
            .collect(),
            content: None,
        })
        .collect(),
        default_option_display_name: "Speed".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

pub fn foveation_preset_schema() -> PresetSchemaNode {
    const PREFIX: &str = "session_settings.video.foveated_encoding";
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Foveation preset".into(),
        strings: [(
            "help".into(),
            "Foveation affects pixelation on the edges of \
            the screen and significantly reduces codec latency. 
It is not recommended to fully disable it, as it may cause \
shutterring and high encode/decode latency!"
                .into(),
        )]
        .into_iter()
        .collect(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options: [
            ("Light", [0.80, 0.80], [8.0, 8.0]),
            ("Medium", [0.66, 0.60], [6.0, 6.0]),
            ("High", [0.45, 0.40], [4.0, 5.0]),
        ]
        .into_iter()
        .map(|(key, center_size, edge_ratio)| {
            let [center_size_x, center_size_y] = center_size;
            let [edge_ratio_x, edge_ratio_y] = edge_ratio;

            HigherOrderChoiceOption {
                display_name: key.into(),
                modifiers: [
                    bool_modifier(&format!("{PREFIX}.enabled"), true),
                    num_modifier(
                        &format!("{PREFIX}.content.center_size.content[0]"),
                        &center_size_x.to_string(),
                    ),
                    num_modifier(
                        &format!("{PREFIX}.content.center_size.content[1]"),
                        &center_size_y.to_string(),
                    ),
                    num_modifier(
                        &format!("{PREFIX}.content.edge_ratio.content[0]"),
                        &edge_ratio_x.to_string(),
                    ),
                    num_modifier(
                        &format!("{PREFIX}.content.edge_ratio.content[1]"),
                        &edge_ratio_y.to_string(),
                    ),
                ]
                .into_iter()
                .collect(),
                content: None,
            }
        })
        .collect(),
        default_option_display_name: "High".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

#[cfg(target_os = "linux")]
pub fn game_audio_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Headset speaker".into(),
        strings: HashMap::new(),
        flags: HashSet::new(),
        options: [
            HigherOrderChoiceOption {
                display_name: "Disabled".into(),
                modifiers: vec![bool_modifier(
                    "session_settings.audio.game_audio.enabled",
                    false,
                )],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "Enabled".into(),
                modifiers: vec![bool_modifier(
                    "session_settings.audio.game_audio.enabled",
                    true,
                )],
                content: None,
            },
        ]
        .into_iter()
        .collect(),
        default_option_display_name: "Enabled".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

#[cfg(target_os = "linux")]
pub fn microphone_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Headset microphone".into(),
        strings: HashMap::new(),
        flags: HashSet::new(),
        options: [
            HigherOrderChoiceOption {
                display_name: "Disabled".into(),
                modifiers: vec![bool_modifier(
                    "session_settings.audio.microphone.enabled",
                    false,
                )],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "Enabled".into(),
                modifiers: vec![bool_modifier(
                    "session_settings.audio.microphone.enabled",
                    true,
                )],
                content: None,
            },
        ]
        .into_iter()
        .collect(),
        default_option_display_name: "Enabled".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn game_audio_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Headset speaker".into(),
        strings: [(
            "notice".into(),
            "You can change the default audio device from the system taskbar tray (bottom right)"
                .into(),
        )]
        .into_iter()
        .collect(),
        flags: HashSet::new(),
        options: vec![
            HigherOrderChoiceOption {
                display_name: "Disabled".into(),
                modifiers: vec![bool_modifier(
                    "session_settings.audio.game_audio.enabled",
                    false,
                )],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "System Default".to_owned(),
                modifiers: vec![
                    bool_modifier("session_settings.audio.game_audio.enabled", true),
                    bool_modifier(
                        "session_settings.audio.game_audio.content.device.set",
                        false,
                    ),
                ],
                content: None,
            },
        ]
        .into_iter()
        .collect(),
        default_option_display_name: "System Default".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn microphone_schema() -> PresetSchemaNode {
    let mut microhone_options = vec![HigherOrderChoiceOption {
        display_name: "Disabled".to_owned(),
        modifiers: vec![bool_modifier(
            "session_settings.audio.microphone.enabled",
            false,
        )],
        content: None,
    }];

    if cfg!(windows) {
        for (key, display_name) in [
            ("Automatic", "Automatic"),
            ("VAC", "Virtual Audio Cable"),
            ("VBCable", "VB Cable"),
            ("VoiceMeeter", "VoiceMeeter"),
            ("VoiceMeeterAux", "VoiceMeeter Aux"),
            ("VoiceMeeterVaio3", "VoiceMeeter VAIO3"),
        ] {
            microhone_options.push(HigherOrderChoiceOption {
                display_name: display_name.into(),
                modifiers: vec![
                    bool_modifier("session_settings.audio.microphone.enabled", true),
                    string_modifier(
                        "session_settings.audio.microphone.content.devices.variant",
                        key,
                    ),
                ],
                content: None,
            })
        }
    }

    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Headset microphone".into(),
        strings: HashMap::new(),
        flags: HashSet::new(),
        options: microhone_options.into_iter().collect(),
        default_option_display_name: "Disabled".into(),
        gui: ChoiceControlType::Dropdown,
    })
}

pub fn hand_tracking_interaction_schema() -> PresetSchemaNode {
    const HELP: &str = r"Disabled: hands cannot emulate buttons. Useful for using Joy-Cons or other non-native controllers.
SteamVR Input 2.0: create separate SteamVR devices for hand tracking.
ALVR bindings: use ALVR hand tracking button bindings. Check the wiki for help.
";

    const PREFIX: &str = "session_settings.headset.controllers.content";

    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Hand tracking interaction".into(),
        strings: [("help".into(), HELP.into())].into_iter().collect(),
        flags: ["steamvr-restart".into()].into_iter().collect(),
        options: [
            HigherOrderChoiceOption {
                display_name: "Disabled".into(),
                modifiers: vec![
                    bool_modifier("session_settings.headset.controllers.enabled", true),
                    bool_modifier(
                        &format!("{PREFIX}.hand_skeleton.content.steamvr_input_2_0"),
                        false,
                    ),
                    bool_modifier(
                        &format!("{PREFIX}.hand_tracking_interaction.enabled"),
                        false,
                    ),
                ],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "SteamVR Input 2.0".into(),
                modifiers: vec![
                    bool_modifier("session_settings.headset.controllers.enabled", true),
                    bool_modifier(&format!("{PREFIX}.hand_skeleton.enabled"), true),
                    bool_modifier(
                        &format!("{PREFIX}.hand_skeleton.content.steamvr_input_2_0"),
                        true,
                    ),
                    bool_modifier(
                        &format!("{PREFIX}.hand_tracking_interaction.enabled"),
                        false,
                    ),
                ],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "ALVR bindings".into(),
                modifiers: vec![
                    bool_modifier("session_settings.headset.controllers.enabled", true),
                    bool_modifier(
                        &format!("{PREFIX}.hand_skeleton.content.steamvr_input_2_0"),
                        false,
                    ),
                    bool_modifier(&format!("{PREFIX}.hand_tracking_interaction.enabled"), true),
                ],
                content: None,
            },
        ]
        .into_iter()
        .collect(),
        default_option_display_name: "SteamVR Input 2.0".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

pub fn eye_face_tracking_schema() -> PresetSchemaNode {
    PresetSchemaNode::HigherOrderChoice(HigherOrderChoiceSchema {
        name: "Eye and face tracking".into(),
        strings: HashMap::new(),
        flags: HashSet::new(),
        options: [
            HigherOrderChoiceOption {
                display_name: "Disabled".into(),
                modifiers: vec![bool_modifier(
                    "session_settings.headset.face_tracking.enabled",
                    false,
                )],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "VRChat Eye OSC".into(),
                modifiers: vec![
                    bool_modifier("session_settings.headset.face_tracking.enabled", true),
                    bool_modifier(
                        "session_settings.headset.face_tracking.content.sink.social_presence.enabled",
                        true,
                    ),
                    string_modifier(
                        "session_settings.headset.face_tracking.content.sink.social_presence.content.variant",
                        "VrchatEyeOsc",
                    ),
                ],
                content: None,
            },
            HigherOrderChoiceOption {
                display_name: "VRCFaceTracking".into(),
                modifiers: vec![
                    bool_modifier("session_settings.headset.face_tracking.enabled", true),
                    bool_modifier(
                        "session_settings.headset.face_tracking.content.sink.social_presence.enabled",
                        true,
                    ),
                    string_modifier(
                        "session_settings.headset.face_tracking.content.sink.social_presence.content.variant",
                        "VrcFaceTracking",
                    ),
                ],
                content: None,
            },
        ]
        .into_iter()
        .collect(),
        default_option_display_name: "Disabled".into(),
        gui: ChoiceControlType::ButtonGroup,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::dashboard::components::settings_controls::presets::higher_order_choice::Control;
    use alvr_server_io::ServerSessionManager;

    fn control() -> Control {
        let PresetSchemaNode::HigherOrderChoice(schema) = performance_profile_schema() else {
            unreachable!()
        };
        Control::new(schema)
    }

    fn session_settings_json(manager: &ServerSessionManager) -> serde_json::Value {
        serde_json::to_value(&manager.session().session_settings).unwrap()
    }

    #[test]
    fn default_session_is_custom() {
        let mut control = control();
        let manager = ServerSessionManager::new(None);
        control.update_session_settings(&session_settings_json(&manager));
        assert_eq!(control.selected_option(), "Custom");
    }

    #[test]
    fn every_profile_applies_cleanly_and_is_recognized() {
        for profile in &PERFORMANCE_PROFILES {
            let mut control = control();

            // Exactly what the server does when the dashboard applies a preset: every path must
            // exist and the result must deserialize into a valid session.
            let mut manager = ServerSessionManager::new(None);
            manager
                .set_session_values(control.option_modifiers(profile.name))
                .unwrap_or_else(|e| panic!("profile {} failed to apply: {e}", profile.name));

            control.update_session_settings(&session_settings_json(&manager));
            assert_eq!(control.selected_option(), profile.name);

            let settings = manager.settings();
            assert_eq!(settings.video.preferred_fps, 72.0);
            assert_eq!(
                settings.video.upscaling.enabled(),
                profile.headset_upscale_factor.is_some()
            );
            assert!(settings.video.adaptive_governor.enabled());
            assert!(settings.video.foveated_encoding.enabled());
        }
    }

    #[test]
    fn manual_change_switches_to_custom() {
        let mut control = control();
        let mut manager = ServerSessionManager::new(None);
        manager
            .set_session_values(control.option_modifiers("Ultra Performance"))
            .unwrap();
        manager
            .set_session_values(vec![alvr_packets::PathValuePair {
                path: alvr_packets::parse_path("session_settings.video.preferred_fps").unwrap(),
                value: serde_json::json!(90.0),
            }])
            .unwrap();

        control.update_session_settings(&session_settings_json(&manager));
        assert_eq!(control.selected_option(), "Custom");

        // Selecting Custom changes nothing
        assert!(control.option_modifiers("Custom").is_empty());
    }
}
