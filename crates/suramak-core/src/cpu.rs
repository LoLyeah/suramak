//! Shared host CPU thread sizing for local inference (Whisper & Local SLM).

/// Returns a bounded inference thread count tuned to physical/big cores.
///
/// Desktops avoid hyperthread sibling contention by halving logical thread
/// counts above 4 and capping at 8; Android caps at 4 threads so ggml barriers
/// stay on the big/mid cores instead of stalling on efficiency cores.
pub fn recommended_inference_threads() -> usize {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    recommended_inference_threads_for(logical, cfg!(target_os = "android"))
}

pub(crate) fn recommended_inference_threads_for(logical: usize, is_android: bool) -> usize {
    let logical = logical.max(1);
    if is_android {
        return (logical / 2).clamp(1, 4);
    }
    if logical <= 4 {
        logical
    } else {
        (logical / 2).clamp(2, 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_prefers_physical_core_estimate_capped_at_eight() {
        assert_eq!(recommended_inference_threads_for(1, false), 1);
        assert_eq!(recommended_inference_threads_for(2, false), 2);
        assert_eq!(recommended_inference_threads_for(4, false), 4);
        assert_eq!(recommended_inference_threads_for(8, false), 4);
        assert_eq!(recommended_inference_threads_for(12, false), 6);
        assert_eq!(recommended_inference_threads_for(16, false), 8);
        assert_eq!(recommended_inference_threads_for(32, false), 8);
    }

    #[test]
    fn android_caps_at_four_big_cores() {
        assert_eq!(recommended_inference_threads_for(2, true), 1);
        assert_eq!(recommended_inference_threads_for(4, true), 2);
        assert_eq!(recommended_inference_threads_for(8, true), 4);
        assert_eq!(recommended_inference_threads_for(12, true), 4);
    }
}
