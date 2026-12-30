//! Experimental AV2: SVT-AV2 encodes, dav2d decodes. Only in builds of the SDK
//! fork with `LK_AV2_DIR`; elsewhere AV2 is shown as not available.

/// How the video gets to the subscriber.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Path {
    /// Peer to peer, see `direct.rs`.
    #[default]
    Relay,
    /// Through our experimental AV2X-enabled LiveKit SFU.
    Routed,
}

impl Path {
    pub fn label(self) -> &'static str {
        match self {
            Path::Relay => "Relay",
            Path::Routed => "Routed",
        }
    }
}

/// Which earlier frames a frame is predicted from, and how the bits are shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Flat,
    Groups2,
    Groups4,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Flat, Profile::Groups2, Profile::Groups4];
    pub fn label(self) -> &'static str {
        match self {
            Profile::Flat => "Flat (L1T1)",
            Profile::Groups2 => "Groups of 2 frames",
            Profile::Groups4 => "Groups of 4 frames",
        }
    }
    pub fn help(self) -> &'static str {
        match self {
            Profile::Flat => "Every frame gets about the same bits: the least delay. WebRTC does the same with AV1.",
            Profile::Groups2 => "One larger frame in 2: a little more delay.",
            Profile::Groups4 => "One much larger frame in 4: compresses better at small sizes, but the subscriber's jitter buffer grows to about 100 ms.",
        }
    }
}

/// Main encoding threads. SVT-AV2 takes a level and not a count: these are the
/// counts its levels give in real-time mode. 0 is automatic: 4, over 720p 8.
pub const THREADS: [u32; 5] = [0, 3, 4, 6, 8];
/// 7 is the slowest preset in RTC mode, 13 the fastest. 0 is automatic.
pub const PRESETS: [u32; 8] = [0, 7, 8, 9, 10, 11, 12, 13];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub path: Path,
    /// 0 is automatic.
    pub threads: u32,
    pub profile: Profile,
    /// 0 is automatic.
    pub preset: u32,
}

impl Options {
    pub fn validate(self) -> Result<(), &'static str> {
        if self.path == Path::Routed && self.profile != Profile::Flat {
            return Err("Routed AV2X currently requires Flat (L1T1)");
        }
        Ok(())
    }
}

/// The SDP name in the SDK fork: AV2 has no registered one yet.
pub const SDP_NAME: &str = "AV2X";

#[cfg(have_av2_encode)]
mod enc_ffi {
    // webrtc-sys/src/av2/svt_av2_encoder.cpp in the SDK fork
    extern "C" {
        pub fn lk_av2_set_encoder_options(preset: i32, threads: i32, levels: i32);
        pub fn lk_av2_encoder_info(info: *mut super::EncoderInfo);
        pub fn lk_av2_encoder_cpu_ns() -> u64;
    }
}

#[cfg(have_av2)]
mod dec_ffi {
    // webrtc-sys/src/av2/dav2d_decoder.cpp in the SDK fork
    extern "C" {
        pub fn lk_av2_decoder_cpu_ns() -> u64;
    }
}

/// For the encoders that start from now on.
#[cfg(have_av2_encode)]
pub fn apply(o: &Options) {
    // Let SVT-AV2 choose automatic tiles (-1) unless the caller pinned them via env.
    if std::env::var_os("LK_AV2_TILE_COLS").is_none() {
        std::env::set_var("LK_AV2_TILE_COLS", "-1");
    }
    if std::env::var_os("LK_AV2_TILE_ROWS").is_none() {
        std::env::set_var("LK_AV2_TILE_ROWS", "-1");
    }
    unsafe {
        enc_ffi::lk_av2_set_encoder_options(o.preset as i32, o.threads as i32, o.profile as i32)
    }
}
#[cfg(not(have_av2_encode))]
pub fn apply(_: &Options) {}

/// What the encoder that started last really uses, also where the options say
/// automatic. `LkAv2EncoderInfo` in the SDK fork.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncoderInfo {
    pub preset: i32,
    pub threads: i32,
    pub tile_columns: i32,
    pub tile_rows: i32,
}

impl EncoderInfo {
    /// Columns first, for example "2x1", or "auto" when the encoder chooses.
    pub fn tiles(&self) -> String {
        match (self.tile_columns, self.tile_rows) {
            (0, 0) => "auto".into(),
            (1, 1) => "None (1x1)".into(),
            (0, r) => format!("auto×{r}"),
            (c, 0) => format!("{c}×auto"),
            (c, r) => format!("{c}x{r}"),
        }
    }
}

#[cfg(have_av2_encode)]
pub fn encoder_info() -> EncoderInfo {
    let mut info = EncoderInfo::default();
    unsafe { enc_ffi::lk_av2_encoder_info(&mut info) };
    info
}
#[cfg(not(have_av2_encode))]
pub fn encoder_info() -> EncoderInfo {
    EncoderInfo::default()
}

/// CPU time used by the encoder and by the decoder, in nanoseconds.
pub fn cpu_ns() -> (u64, u64) {
    #[cfg(have_av2_encode)]
    let enc = unsafe { enc_ffi::lk_av2_encoder_cpu_ns() };
    #[cfg(not(have_av2_encode))]
    let enc = 0;

    #[cfg(have_av2)]
    let dec = unsafe { dec_ffi::lk_av2_decoder_cpu_ns() };
    #[cfg(not(have_av2))]
    let dec = 0;

    (enc, dec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_as_text() {
        let info = |tile_columns, tile_rows| EncoderInfo {
            tile_columns,
            tile_rows,
            ..Default::default()
        };
        assert_eq!(info(4, 2).tiles(), "4x2");
        assert_eq!(info(1, 1).tiles(), "None (1x1)");
        assert_eq!(info(0, 0).tiles(), "auto");
    }
}

#[cfg(test)]
mod routed_tests {
    use super::*;

    #[test]
    fn routed_requires_flat_profile() {
        for profile in Profile::ALL {
            let o = Options {
                path: Path::Routed,
                profile,
                ..Default::default()
            };
            assert_eq!(o.validate().is_ok(), profile == Profile::Flat);
            assert!(Options {
                path: Path::Relay,
                ..o
            }
            .validate()
            .is_ok());
        }
    }
}
