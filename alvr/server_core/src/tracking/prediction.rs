use std::time::Duration;

/// How the controller extrapolation is split between ALVR (server side `DeviceMotion::predict`) and
/// SteamVR (`DriverPose_t::poseTimeOffset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerPredictionPlan {
    /// Timestamp the server extrapolates the controller motion to (>= poll timestamp)
    pub server_target_timestamp: Duration,
    /// Time offset SteamVR extrapolates by on top of that
    pub steamvr_pose_time_offset: Duration,
}

/// ALVR Lite: compute the controller prediction.
///
/// Original ALVR behavior (scale = 1, no cap): the total extrapolation equals the motion-to-photon
/// latency, of which `steamvr_pipeline_offset` is done by SteamVR and the rest by the server. When
/// the latency was smaller than the SteamVR offset, the server extrapolated *backwards* to
/// compensate; here SteamVR's share is reduced instead (same total, no backwards extrapolation).
///
/// With `scale` < 1 or a `max_total` cap the total extrapolation is reduced. Linear extrapolation of
/// velocity over long intervals overshoots at the end of fast movements, which is the "stretched
/// arms" artifact seen with high latency.
pub fn plan_controller_prediction(
    poll_timestamp: Duration,
    motion_to_photon: Duration,
    steamvr_pipeline_offset: Duration,
    scale: f32,
    max_total: Option<Duration>,
) -> ControllerPredictionPlan {
    let scale = if scale.is_finite() {
        scale.clamp(0.0, 1.0)
    } else {
        1.0
    };

    let mut total = motion_to_photon.mul_f32(scale);
    if let Some(max_total) = max_total {
        total = total.min(max_total);
    }

    let steamvr_pose_time_offset = steamvr_pipeline_offset.min(total);

    ControllerPredictionPlan {
        server_target_timestamp: poll_timestamp + (total - steamvr_pose_time_offset),
        steamvr_pose_time_offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn default_settings_match_original_total_prediction() {
        let plan = plan_controller_prediction(ms(1000), ms(60), ms(29), 1.0, None);
        assert_eq!(plan.steamvr_pose_time_offset, ms(29));
        assert_eq!(plan.server_target_timestamp, ms(1031));
        // total = server share + SteamVR share = motion-to-photon latency
        assert_eq!(
            plan.server_target_timestamp - ms(1000) + plan.steamvr_pose_time_offset,
            ms(60)
        );
    }

    #[test]
    fn low_latency_does_not_extrapolate_backwards() {
        let plan = plan_controller_prediction(ms(1000), ms(20), ms(29), 1.0, None);
        assert_eq!(plan.server_target_timestamp, ms(1000));
        assert_eq!(plan.steamvr_pose_time_offset, ms(20));
    }

    #[test]
    fn scale_and_cap_reduce_total_prediction() {
        let plan = plan_controller_prediction(ms(1000), ms(100), ms(29), 0.5, None);
        assert_eq!(
            plan.server_target_timestamp - ms(1000) + plan.steamvr_pose_time_offset,
            ms(50)
        );

        let plan = plan_controller_prediction(ms(1000), ms(100), ms(29), 1.0, Some(ms(40)));
        assert_eq!(
            plan.server_target_timestamp - ms(1000) + plan.steamvr_pose_time_offset,
            ms(40)
        );
        assert_eq!(plan.steamvr_pose_time_offset, ms(29));
    }

    #[test]
    fn zero_scale_disables_extra_prediction() {
        let plan = plan_controller_prediction(ms(1000), ms(100), ms(29), 0.0, None);
        assert_eq!(plan.server_target_timestamp, ms(1000));
        assert_eq!(plan.steamvr_pose_time_offset, Duration::ZERO);
    }

    #[test]
    fn invalid_scale_falls_back_to_original_behavior() {
        let plan = plan_controller_prediction(ms(1000), ms(60), ms(29), f32::NAN, None);
        assert_eq!(
            plan.server_target_timestamp - ms(1000) + plan.steamvr_pose_time_offset,
            ms(60)
        );
        let plan = plan_controller_prediction(ms(1000), ms(60), ms(29), 7.0, None);
        assert_eq!(
            plan.server_target_timestamp - ms(1000) + plan.steamvr_pose_time_offset,
            ms(60)
        );
    }
}
