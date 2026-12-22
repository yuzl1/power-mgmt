use crate::error::PolicyError;

pub const MIN_PULSE_MS: u32 = 10;
/// Default global cap for short presses, matching the product requirement.
pub const DEFAULT_MAX_PULSE_MS: u32 = 1000;
/// Absolute ceiling even if settings are misconfigured.
pub const HARD_MAX_PULSE_MS: u32 = 5000;
pub const DEFAULT_PULSE_MS: u32 = 150;
pub const MIN_FORCE_OFF_MS: u32 = 4000;
pub const MAX_FORCE_OFF_MS: u32 = 6000;
pub const DEFAULT_FORCE_OFF_MS: u32 = 5000;
pub const MIN_HARD_RESET_MS: u32 = 10;

/// Clamp a short POWER SW / RESET SW pulse to the strictest configured limit.
///
/// Order of limits: requested/device default -> step max -> global setting ->
/// node max -> channel max. A zero or sub-minimum request is rejected rather than
/// silently coerced, while over-limit requests are clamped.
pub fn effective_short_pulse(
    requested: Option<u32>,
    device_default: u32,
    step_max: u32,
    global_max: u32,
    node_max: Option<u32>,
    channel_max: Option<u32>,
) -> Result<u32, PolicyError> {
    let requested = requested.unwrap_or(device_default);
    if requested == 0 {
        return Err(PolicyError::ZeroPulse);
    }
    let global_max = global_max.min(HARD_MAX_PULSE_MS);
    let mut max = step_max.min(global_max);
    if let Some(node_max) = node_max {
        max = max.min(node_max);
    }
    if let Some(channel_max) = channel_max {
        max = max.min(channel_max.max(MIN_PULSE_MS));
    }
    if max < MIN_PULSE_MS {
        return Err(PolicyError::NoHeadroom { max });
    }
    if requested < MIN_PULSE_MS {
        return Err(PolicyError::BelowMinimum {
            requested,
            min: MIN_PULSE_MS,
        });
    }
    Ok(requested.min(max))
}

/// Force-off is a safety-sensitive long hold. Unlike short pulses it must never
/// be silently clamped: a request outside the allowed range is rejected.
pub fn validate_hold_pulse(
    requested_ms: u32,
    min_ms: u32,
    max_ms: u32,
) -> Result<u32, PolicyError> {
    let min_ms = min_ms.max(MIN_FORCE_OFF_MS);
    let max_ms = max_ms.min(MAX_FORCE_OFF_MS);
    if requested_ms < min_ms || requested_ms > max_ms {
        return Err(PolicyError::HoldOutOfRange {
            requested: requested_ms,
            min: min_ms,
            max: max_ms,
        });
    }
    Ok(requested_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_pulse_clamps_to_global_limit() {
        assert_eq!(
            effective_short_pulse(Some(9999), 150, 2000, 1000, None, None).unwrap(),
            1000
        );
        assert_eq!(
            effective_short_pulse(Some(150), 150, 2000, 1000, None, None).unwrap(),
            150
        );
        assert_eq!(
            effective_short_pulse(Some(50), 150, 50, 1000, None, None).unwrap(),
            50
        );
    }

    #[test]
    fn short_pulse_clamps_to_node_and_channel_limits() {
        assert_eq!(
            effective_short_pulse(Some(900), 150, 2000, 1000, Some(500), None).unwrap(),
            500
        );
        assert_eq!(
            effective_short_pulse(Some(900), 150, 2000, 1000, Some(500), Some(300)).unwrap(),
            300
        );
        assert_eq!(
            effective_short_pulse(None, 150, 2000, 1000, Some(500), None).unwrap(),
            150
        );
    }

    #[test]
    fn short_pulse_rejects_zero_and_below_minimum() {
        assert_eq!(
            effective_short_pulse(Some(0), 150, 1000, 1000, None, None),
            Err(PolicyError::ZeroPulse)
        );
        assert_eq!(
            effective_short_pulse(Some(5), 150, 1000, 1000, None, None),
            Err(PolicyError::BelowMinimum {
                requested: 5,
                min: MIN_PULSE_MS
            })
        );
    }

    #[test]
    fn short_pulse_enforces_hard_ceiling_and_headroom() {
        assert_eq!(
            effective_short_pulse(Some(9000), 150, 9000, 9000, None, None).unwrap(),
            HARD_MAX_PULSE_MS
        );
        assert_eq!(
            effective_short_pulse(Some(150), 150, 5, 1000, None, None),
            Err(PolicyError::NoHeadroom { max: 5 })
        );
    }

    #[test]
    fn hold_pulse_validates_instead_of_clamping() {
        assert!(validate_hold_pulse(3999, 3000, 6000).is_err());
        assert_eq!(validate_hold_pulse(4000, 3000, 6000).unwrap(), 4000);
        assert_eq!(validate_hold_pulse(5000, 3000, 6000).unwrap(), 5000);
        assert_eq!(validate_hold_pulse(6000, 3000, 6000).unwrap(), 6000);
        assert!(validate_hold_pulse(6001, 3000, 6000).is_err());
    }

    #[test]
    fn hold_pulse_cannot_widen_hard_limits() {
        assert!(validate_hold_pulse(1000, 1000, 10000).is_err());
        assert!(validate_hold_pulse(9000, 1000, 10000).is_err());
        assert_eq!(validate_hold_pulse(5000, 1000, 10000).unwrap(), 5000);
    }
}
