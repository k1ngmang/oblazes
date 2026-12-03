use serde::{Deserialize, Serialize};

pub const CANVAS: [u32; 2] = [2560, 1440];
pub const CANVAS_FPS: u32 = 60;
pub const AUDIO_SAMPLE_RATE: u32 = 44_100;
pub const AUDIO_KBPS: u32 = 128;
pub const KEYFRAME_SECS: u32 = 2;
pub const PREVIEW: [usize; 2] = [960, 540];
pub const PRIMARY: &str = "rtmps://a.rtmps.youtube.com:443/live2";
pub const BACKUP: &str = "rtmps://b.rtmps.youtube.com:443/live2?backup=1";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Qhd60,
    #[default]
    Fhd60,
    Fhd30,
    Hd30,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Qhd60, Self::Fhd60, Self::Fhd30, Self::Hd30];

    pub fn spec(self) -> Spec {
        match self {
            Self::Qhd60 => Spec::new(2560, 1440, 60, 34_000),
            Self::Fhd60 => Spec::new(1920, 1080, 60, 17_000),
            Self::Fhd30 => Spec::new(1920, 1080, 30, 14_000),
            Self::Hd30 => Spec::new(1280, 720, 30, 8_000),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Qhd60 => "1440p60",
            Self::Fhd60 => "1080p60",
            Self::Fhd30 => "1080p30",
            Self::Hd30 => "720p30",
        }
    }

    pub fn from_id(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|quality| quality.id() == value)
    }

    pub fn label(self) -> String {
        let spec = self.spec();
        format!(
            "{}p / {} FPS · {} Мбит/с",
            spec.height,
            spec.fps,
            spec.kbps / 1000
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
}

impl Spec {
    const fn new(width: u32, height: u32, fps: u32, kbps: u32) -> Self {
        Self {
            width,
            height,
            fps,
            kbps,
        }
    }

    pub fn fps_divisor(self) -> u32 {
        CANVAS_FPS / self.fps
    }
}

pub fn valid_key(input: &str) -> Option<&str> {
    let key = input.trim();
    (!key.is_empty() && key.len() <= 512 && key.bytes().all(|byte| byte.is_ascii_graphic()))
        .then_some(key)
}

pub const PENDING_STOP: i32 = i32::MIN;
pub const CONNECTION_TIMEOUT: i32 = i32::MIN + 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputStatus {
    #[default]
    Idle,
    Connecting,
    Sending {
        dropped: i32,
    },
    Reconnecting,
    Stopping,
    Failed(i32),
}

impl OutputStatus {
    pub fn busy(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Sending { .. } | Self::Reconnecting | Self::Stopping
        )
    }

    pub fn from_output(
        stop_code: i32,
        stopping: bool,
        reconnecting: bool,
        sent_bytes: bool,
        dropped: i32,
    ) -> Self {
        if stop_code != PENDING_STOP {
            return if stop_code == 0 || stopping {
                Self::Idle
            } else {
                Self::Failed(stop_code)
            };
        }
        if stopping {
            Self::Stopping
        } else if reconnecting {
            Self::Reconnecting
        } else if sent_bytes {
            Self::Sending { dropped }
        } else {
            Self::Connecting
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputStatus::*;

    #[test]
    fn default_is_full_hd_60() {
        assert_eq!(Quality::default(), Quality::Fhd60);
        assert_eq!(Quality::default().spec(), Spec::new(1920, 1080, 60, 17_000));
    }

    #[test]
    fn qhd_uses_full_canvas() {
        let qhd = Quality::Qhd60.spec();
        assert_eq!([qhd.width, qhd.height], CANVAS);
        assert_eq!(qhd.kbps, 34_000);
    }

    #[test]
    fn fallback_is_720p_and_uses_less_bandwidth() {
        let low = Quality::Hd30.spec();
        assert_eq!(low, Spec::new(1280, 720, 30, 8_000));
        assert!(low.kbps < Quality::Fhd30.spec().kbps);
    }

    #[test]
    fn all_outputs_fit_canvas_and_preserve_aspect_ratio() {
        for quality in Quality::ALL {
            let spec = quality.spec();
            assert!(spec.width <= CANVAS[0] && spec.height <= CANVAS[1]);
            assert_eq!(spec.width * 9, spec.height * 16);
            assert_eq!((spec.width % 2, spec.height % 2), (0, 0));
        }
    }

    #[test]
    fn every_fps_is_an_integral_divisor_of_canvas_fps() {
        for quality in Quality::ALL {
            let spec = quality.spec();
            assert_eq!(spec.fps_divisor() * spec.fps, CANVAS_FPS);
        }
    }

    #[test]
    fn all_profiles_have_distinct_stable_ids() {
        for quality in Quality::ALL {
            assert_eq!(Quality::from_id(quality.id()), Some(quality));
        }
        assert_eq!(Quality::from_id("1080p120"), None);
    }

    #[test]
    fn standard_ingest_audio_and_keyframe_interval() {
        assert_eq!(
            (KEYFRAME_SECS, AUDIO_SAMPLE_RATE, AUDIO_KBPS),
            (2, 44_100, 128)
        );
    }

    #[test]
    fn trim_pasted_key() {
        assert_eq!(valid_key("  x1_ab-c2\r\n"), Some("x1_ab-c2"));
    }

    #[test]
    fn reject_blank_keys() {
        for key in ["", " ", "\r\n", "\t"] {
            assert_eq!(valid_key(key), None);
        }
    }

    #[test]
    fn reject_keys_with_internal_whitespace_or_control_bytes() {
        for key in ["abc def", "abc\u{0}def", "abc\ndef", "abc\tdef", "облейз"] {
            assert_eq!(valid_key(key), None);
        }
    }

    #[test]
    fn reject_unreasonably_long_keys() {
        assert!(valid_key(&"x".repeat(512)).is_some());
        assert!(valid_key(&"x".repeat(513)).is_none());
    }

    #[test]
    fn both_destinations_use_youtube_rtmps() {
        assert!(PRIMARY.starts_with("rtmps://a.rtmps.youtube.com:443/"));
        assert!(BACKUP.starts_with("rtmps://b.rtmps.youtube.com:443/"));
    }

    #[test]
    fn waiting_for_first_bytes_is_connecting() {
        assert_eq!(
            OutputStatus::from_output(PENDING_STOP, false, false, false, 0),
            Connecting
        );
    }

    #[test]
    fn sending_reports_drops() {
        assert_eq!(
            OutputStatus::from_output(PENDING_STOP, false, false, true, 7),
            Sending { dropped: 7 }
        );
    }

    #[test]
    fn reconnect_takes_priority_over_previously_sent_bytes() {
        assert_eq!(
            OutputStatus::from_output(PENDING_STOP, false, true, true, 4),
            Reconnecting
        );
    }

    #[test]
    fn stop_during_a_reconnect_stays_busy_until_callback() {
        assert_eq!(
            OutputStatus::from_output(PENDING_STOP, true, true, true, 0),
            Stopping
        );
        assert_eq!(OutputStatus::from_output(0, true, false, true, 0), Idle);
    }

    #[test]
    fn unexpected_disconnect_shows_failure_even_with_stale_byte_counter() {
        assert_eq!(
            OutputStatus::from_output(-5, false, true, true, 0),
            Failed(-5)
        );
    }

    #[test]
    fn intentional_stop_does_not_show_a_network_error() {
        assert_eq!(OutputStatus::from_output(-5, true, false, false, 0), Idle);
    }

    #[test]
    fn all_unfinished_session_states_block_start() {
        for status in [Connecting, Sending { dropped: 0 }, Reconnecting, Stopping] {
            assert!(status.busy());
        }
        assert!(!Idle.busy());
        assert!(!Failed(CONNECTION_TIMEOUT).busy());
    }
}
