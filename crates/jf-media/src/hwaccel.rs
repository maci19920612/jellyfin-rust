//! Hardware video acceleration: the backends, the libav device and frame contexts a hardware
//! transcode needs, and the startup check of the configured backend.
//!
//! A hardware transcode decodes on the GPU when the decoder supports the source's codec there
//! (software otherwise), copies each frame to system memory, scales it to NV12 on the CPU,
//! uploads it into a frame pool on the encoder's device and encodes it on the GPU. Every backend
//! runs that same pipeline, so the VideoToolbox runs on a Mac also exercise the code that VAAPI,
//! QSV and NVENC use.

use std::ffi::CString;
use std::fmt;
use std::ptr::{self, NonNull};
use std::str::FromStr;

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HwAccel {
    #[default]
    None,
    VideoToolbox,
    Vaapi,
    Nvenc,
    Qsv,
}

/// A `--hwaccel` value that names no backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownHwAccel(pub String);

impl fmt::Display for UnknownHwAccel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown hardware acceleration {:?} (expected none, videotoolbox, vaapi, qsv or nvenc)",
            self.0
        )
    }
}

impl std::error::Error for UnknownHwAccel {}

impl FromStr for HwAccel {
    type Err = UnknownHwAccel;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Ok(Self::None),
            "videotoolbox" | "vt" => Ok(Self::VideoToolbox),
            "vaapi" => Ok(Self::Vaapi),
            "nvenc" | "cuda" => Ok(Self::Nvenc),
            "qsv" => Ok(Self::Qsv),
            _ => Err(UnknownHwAccel(s.to_string())),
        }
    }
}

impl fmt::Display for HwAccel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "none",
            Self::VideoToolbox => "videotoolbox",
            Self::Vaapi => "vaapi",
            Self::Nvenc => "nvenc",
            Self::Qsv => "qsv",
        })
    }
}

impl HwAccel {
    /// The backend `s` names, `None` for a name it does not know.
    pub fn parse(s: &str) -> Self {
        s.parse().unwrap_or_default()
    }

    pub fn video_encoder(self) -> &'static str {
        match self {
            Self::None => "libx264",
            Self::VideoToolbox => "h264_videotoolbox",
            Self::Vaapi => "h264_vaapi",
            Self::Nvenc => "h264_nvenc",
            Self::Qsv => "h264_qsv",
        }
    }

    /// Whether the backend reaches the GPU through device nodes: `/dev/dri` for VAAPI and QSV,
    /// `/dev/nvidia*` for NVENC.
    pub fn uses_device_nodes(self) -> bool {
        matches!(self, Self::Vaapi | Self::Qsv | Self::Nvenc)
    }

    /// Whether `--hwaccel-device` means something for the backend: a DRM render node for VAAPI
    /// and QSV, a CUDA device index for NVENC.
    pub fn takes_device(self) -> bool {
        self.uses_device_nodes()
    }

    /// The pixel format of the hardware frames the backend's encoder takes.
    pub(crate) fn frames_format(self) -> Option<ffi::AVPixelFormat> {
        use ffi::AVPixelFormat::*;
        match self {
            Self::None => None,
            Self::VideoToolbox => Some(AV_PIX_FMT_VIDEOTOOLBOX),
            Self::Vaapi => Some(AV_PIX_FMT_VAAPI),
            Self::Qsv => Some(AV_PIX_FMT_QSV),
            Self::Nvenc => Some(AV_PIX_FMT_CUDA),
        }
    }
}

/// A libav error code with what was being done, as a message.
fn check(ret: i32, doing: impl FnOnce() -> String) -> Result<(), String> {
    if ret < 0 {
        Err(format!("{}: {}", doing(), ffmpeg::Error::from(ret)))
    } else {
        Ok(())
    }
}

fn device_type_name(kind: ffi::AVHWDeviceType) -> String {
    // SAFETY: av_hwdevice_get_type_name returns a static string or null.
    let name = unsafe { ffi::av_hwdevice_get_type_name(kind) };
    if name.is_null() {
        return format!("{kind:?}");
    }
    // SAFETY: a non-null result is a NUL-terminated static string.
    unsafe { std::ffi::CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned()
}

/// Whether this FFmpeg build can open devices of type `kind`.
fn device_type_supported(kind: ffi::AVHWDeviceType) -> bool {
    let mut next = ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE;
    loop {
        // SAFETY: av_hwdevice_iterate_types takes any device type and only reads it.
        next = unsafe { ffi::av_hwdevice_iterate_types(next) };
        if next == ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE {
            return false;
        }
        if next == kind {
            return true;
        }
    }
}

/// A reference to a libav hardware device context.
pub(crate) struct HwDevice(NonNull<ffi::AVBufferRef>);

impl HwDevice {
    /// Opens a device of type `kind`: `device` picks which one (a DRM render node for VAAPI, a
    /// CUDA device index), `None` the default.
    fn create(kind: ffi::AVHWDeviceType, device: Option<&str>) -> Result<Self, String> {
        let doing = || {
            let name = device_type_name(kind);
            match device {
                Some(d) => format!("could not open the {name} device {d}"),
                None => format!("could not open the default {name} device"),
            }
        };
        if !device_type_supported(kind) {
            // av_hwdevice_ctx_create would fail with "Cannot allocate memory".
            return Err(format!(
                "{}: this FFmpeg build has no {} support",
                doing(),
                device_type_name(kind)
            ));
        }
        let device_c = device
            .map(CString::new)
            .transpose()
            .map_err(|_| format!("{}: the name contains a NUL byte", doing()))?;
        let mut ctx = ptr::null_mut();
        // SAFETY: `ctx` receives a new reference or stays null; the device name outlives the
        // call, which only reads it.
        let ret = unsafe {
            ffi::av_hwdevice_ctx_create(
                &mut ctx,
                kind,
                device_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                ptr::null_mut(),
                0,
            )
        };
        check(ret, doing)?;
        NonNull::new(ctx).map(Self).ok_or_else(doing)
    }

    /// A device of type `kind` on the same hardware, such as QSV on a VAAPI device.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn derive(&self, kind: ffi::AVHWDeviceType) -> Result<Self, String> {
        let doing = || format!("could not derive a {} device", device_type_name(kind));
        let mut ctx = ptr::null_mut();
        // SAFETY: `self` holds a valid device reference; `ctx` receives a new one or stays null.
        let ret = unsafe { ffi::av_hwdevice_ctx_create_derived(&mut ctx, kind, self.as_ptr(), 0) };
        check(ret, doing)?;
        NonNull::new(ctx).map(Self).ok_or_else(doing)
    }

    pub(crate) fn as_ptr(&self) -> *mut ffi::AVBufferRef {
        self.0.as_ptr()
    }

    /// A new reference to the device, for a codec context to own.
    pub(crate) fn new_ref(&self) -> *mut ffi::AVBufferRef {
        // SAFETY: `self` holds a valid reference.
        unsafe { ffi::av_buffer_ref(self.as_ptr()) }
    }

    pub(crate) fn kind(&self) -> ffi::AVHWDeviceType {
        // SAFETY: the data of a device reference is its AVHWDeviceContext.
        unsafe { (*((*self.as_ptr()).data as *const ffi::AVHWDeviceContext)).type_ }
    }
}

impl Clone for HwDevice {
    fn clone(&self) -> Self {
        Self(NonNull::new(self.new_ref()).expect("av_buffer_ref: out of memory"))
    }
}

impl Drop for HwDevice {
    fn drop(&mut self) {
        let mut ptr = self.as_ptr();
        // SAFETY: this reference is owned and released once.
        unsafe { ffi::av_buffer_unref(&mut ptr) };
    }
}

/// The hardware devices of a transcode: the one frames are decoded on and the one the encoder
/// takes its frames from. They differ for QSV on Linux only, which decodes on the VAAPI device
/// that its QSV device is derived from, as Jellyfin does.
pub(crate) struct HwDevices {
    pub(crate) mode: HwAccel,
    pub(crate) decode: HwDevice,
    pub(crate) encode: HwDevice,
}

impl HwDevices {
    /// Opens the devices of `mode`. `device` picks the GPU: a DRM render node such as
    /// `/dev/dri/renderD129` or `/dev/dri/by-path/pci-0000:00:02.0-render` for VAAPI and QSV, a
    /// CUDA device index for NVENC; VideoToolbox has no choice. `None` takes the default.
    pub(crate) fn open(mode: HwAccel, device: Option<&str>) -> Result<Self, String> {
        use ffi::AVHWDeviceType::*;
        let device = if mode.takes_device() { device } else { None };
        let (decode, encode) = match mode {
            HwAccel::None => return Err("no hardware acceleration is configured".to_string()),
            HwAccel::VideoToolbox => {
                let vt = HwDevice::create(AV_HWDEVICE_TYPE_VIDEOTOOLBOX, None)?;
                (vt.clone(), vt)
            }
            HwAccel::Vaapi => {
                let va = HwDevice::create(AV_HWDEVICE_TYPE_VAAPI, device)?;
                (va.clone(), va)
            }
            #[cfg(target_os = "linux")]
            HwAccel::Qsv => {
                let va = HwDevice::create(AV_HWDEVICE_TYPE_VAAPI, device)?;
                let qsv = va.derive(AV_HWDEVICE_TYPE_QSV)?;
                (va, qsv)
            }
            #[cfg(not(target_os = "linux"))]
            HwAccel::Qsv => {
                let qsv = HwDevice::create(AV_HWDEVICE_TYPE_QSV, device)?;
                (qsv.clone(), qsv)
            }
            HwAccel::Nvenc => {
                let cuda = HwDevice::create(AV_HWDEVICE_TYPE_CUDA, device)?;
                (cuda.clone(), cuda)
            }
        };
        Ok(Self {
            mode,
            decode,
            encode,
        })
    }
}

/// Makes the decoder context `ctx` decode on `device` when its codec can, and returns whether
/// it can. Call it before the decoder is opened. libav's default format choice then takes the
/// device's hardware format, and falls back to software decoding by itself when the hardware
/// turns the stream down (an unsupported profile, say).
///
/// # Safety
///
/// `ctx` must be a valid decoder context that has not been opened yet.
pub(crate) unsafe fn enable_hw_decoding(ctx: *mut ffi::AVCodecContext, device: &HwDevice) -> bool {
    // SAFETY: the caller passes a valid context; libav returns static codec descriptions.
    unsafe {
        let codec = ffi::avcodec_find_decoder((*ctx).codec_id);
        if codec.is_null() {
            return false;
        }
        let kind = device.kind();
        let device_ctx_method = ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32;
        let supported = (0..)
            .map(|i| ffi::avcodec_get_hw_config(codec, i))
            .take_while(|config| !config.is_null())
            .any(|config| (*config).methods & device_ctx_method != 0 && (*config).device_type == kind);
        if supported {
            (*ctx).hw_device_ctx = device.new_ref();
        }
        supported
    }
}

/// Whether `frame` holds hardware surfaces rather than pixels in system memory.
pub(crate) fn is_hw_frame(frame: &ffmpeg::frame::Video) -> bool {
    // SAFETY: reading a field of a valid frame.
    unsafe { !(*frame.as_ptr()).hw_frames_ctx.is_null() }
}

/// Copies the hardware frame `src` into system memory, in the first format its device offers
/// (NV12, or P010 for 10-bit sources).
pub(crate) fn download(
    src: &ffmpeg::frame::Video,
    dst: &mut ffmpeg::frame::Video,
) -> Result<(), String> {
    // SAFETY: both frames are valid; `dst` is unreferenced first so that libav allocates it.
    let ret = unsafe {
        ffi::av_frame_unref(dst.as_mut_ptr());
        ffi::av_hwframe_transfer_data(dst.as_mut_ptr(), src.as_ptr(), 0)
    };
    check(ret, || "could not copy a decoded frame from the GPU".to_string())
}

/// A pool of hardware frames of one size, which a hardware encoder takes its input from.
pub(crate) struct HwFrames {
    ctx: NonNull<ffi::AVBufferRef>,
    /// The frame last uploaded into.
    frame: ffmpeg::frame::Video,
}

impl HwFrames {
    /// Frames a QSV pool holds. QSV pools cannot grow; the others grow on demand.
    const QSV_POOL_SIZE: i32 = 32;

    /// A pool of `format` frames of `width` x `height` on `device`, filled from NV12.
    pub(crate) fn new(
        device: &HwDevice,
        format: ffi::AVPixelFormat,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let doing = || format!("could not create a pool of {width}x{height} GPU frames");
        // SAFETY: `device` holds a valid device reference.
        let ctx = NonNull::new(unsafe { ffi::av_hwframe_ctx_alloc(device.as_ptr()) })
            .ok_or_else(doing)?;
        let pool = Self {
            ctx,
            frame: ffmpeg::frame::Video::empty(),
        };
        // SAFETY: the data of a frames reference is its AVHWFramesContext, which is filled in
        // before av_hwframe_ctx_init as libav requires. On failure `pool` releases it.
        let ret = unsafe {
            let frames = (*pool.as_ptr()).data as *mut ffi::AVHWFramesContext;
            (*frames).format = format;
            (*frames).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*frames).width = width as i32;
            (*frames).height = height as i32;
            if format == ffi::AVPixelFormat::AV_PIX_FMT_QSV {
                (*frames).initial_pool_size = Self::QSV_POOL_SIZE;
            }
            ffi::av_hwframe_ctx_init(pool.as_ptr())
        };
        check(ret, doing)?;
        Ok(pool)
    }

    pub(crate) fn as_ptr(&self) -> *mut ffi::AVBufferRef {
        self.ctx.as_ptr()
    }

    /// The pixel format of the pool's frames.
    pub(crate) fn format(&self) -> ffi::AVPixelFormat {
        // SAFETY: the data of a frames reference is its AVHWFramesContext.
        unsafe { (*((*self.as_ptr()).data as *const ffi::AVHWFramesContext)).format }
    }

    /// Copies `src`, an NV12 frame of the pool's size in system memory, into a frame of the
    /// pool, which [`Self::frame`] then returns. The encoder keeps its own reference to a frame
    /// it is sent, so the next upload may reuse this one.
    pub(crate) fn upload(&mut self, src: &ffmpeg::frame::Video) -> Result<(), String> {
        // SAFETY: the pool and both frames are valid; the frame is unreferenced before it gets
        // a buffer of the pool.
        let ret = unsafe {
            ffi::av_frame_unref(self.frame.as_mut_ptr());
            let ret = ffi::av_hwframe_get_buffer(self.as_ptr(), self.frame.as_mut_ptr(), 0);
            if ret < 0 {
                ret
            } else {
                ffi::av_hwframe_transfer_data(self.frame.as_mut_ptr(), src.as_ptr(), 0)
            }
        };
        check(ret, || "could not copy a frame to the GPU".to_string())
    }

    /// The frame last uploaded into.
    pub(crate) fn frame(&self) -> &ffmpeg::frame::Video {
        &self.frame
    }

    pub(crate) fn frame_mut(&mut self) -> &mut ffmpeg::frame::Video {
        &mut self.frame
    }
}

impl Drop for HwFrames {
    fn drop(&mut self) {
        let mut ptr = self.as_ptr();
        // SAFETY: this reference is owned and released once.
        unsafe { ffi::av_buffer_unref(&mut ptr) };
    }
}

/// Checks at startup that `mode` works on this machine: opens its devices and encodes a few
/// frames as a transcode would, in a media worker sandboxed like a transcode's or, when jobs
/// run in-process, in this process. Logs the outcome and returns the backend transcodes are to
/// use: `mode`, or [`HwAccel::None`] when it does not work, so that a broken setup is reported
/// once and loudly instead of every transcode falling back to libx264 on its own.
pub async fn check_hwaccel(mode: HwAccel, device: Option<String>) -> HwAccel {
    if mode == HwAccel::None {
        return mode;
    }
    let in_worker = crate::worker::worker_executable();
    let result = match &in_worker {
        Some(exe) => {
            let request = crate::worker::WorkerRequest::HwAccelProbe {
                hwaccel: mode,
                device: device.clone(),
            };
            crate::worker::run_for_result::<String>(exe, request).await
        }
        None => {
            let device = device.clone();
            tokio::task::spawn_blocking(move || {
                crate::transcode::probe_hw_encoding_sync(mode, device.as_deref())
            })
            .await
            .unwrap_or_else(|e| Err(format!("the probe panicked: {e}")))
        }
    };
    match result {
        Ok(used) => {
            info!(hwaccel = %mode, "hardware transcoding works: {used}");
            mode
        }
        Err(e) => {
            error!(
                hwaccel = %mode,
                device = device.as_deref().unwrap_or("default"),
                error = %e,
                "hardware transcoding does not work here: every transcode will encode with \
                 libx264 on the CPU"
            );
            // Only Linux workers have a sandbox (Landlock) that can keep a driver from its GPU.
            if cfg!(target_os = "linux") && in_worker.is_some() && mode.uses_device_nodes() {
                warn!(
                    "if hardware transcoding works with --media-isolation in-process, the media \
                     worker's sandbox blocks the GPU driver: please report it"
                );
            }
            HwAccel::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backends_parse_from_their_names() {
        assert_eq!("videotoolbox".parse(), Ok(HwAccel::VideoToolbox));
        assert_eq!(" VAAPI ".parse(), Ok(HwAccel::Vaapi));
        assert_eq!("qsv".parse(), Ok(HwAccel::Qsv));
        assert_eq!("cuda".parse(), Ok(HwAccel::Nvenc));
        assert_eq!("none".parse(), Ok(HwAccel::None));
        assert_eq!("".parse(), Ok(HwAccel::None));
        assert_eq!(
            "vappi".parse::<HwAccel>(),
            Err(UnknownHwAccel("vappi".to_string()))
        );
        assert_eq!(HwAccel::parse("vappi"), HwAccel::None);
        for mode in [
            HwAccel::None,
            HwAccel::VideoToolbox,
            HwAccel::Vaapi,
            HwAccel::Nvenc,
            HwAccel::Qsv,
        ] {
            assert_eq!(mode.to_string().parse(), Ok(mode));
        }
    }

    #[test]
    fn hwaccel_encoder_mapping() {
        assert_eq!(HwAccel::parse("videotoolbox").video_encoder(), "h264_videotoolbox");
        assert_eq!(HwAccel::parse("nvenc").video_encoder(), "h264_nvenc");
        assert_eq!(HwAccel::parse("none").video_encoder(), "libx264");
    }

    #[test]
    fn only_gpu_backends_take_a_device() {
        assert!(HwAccel::Vaapi.takes_device());
        assert!(HwAccel::Qsv.takes_device());
        assert!(HwAccel::Nvenc.takes_device());
        assert!(!HwAccel::VideoToolbox.takes_device());
        assert!(!HwAccel::None.takes_device());
    }

    #[test]
    fn opening_no_backend_fails() {
        crate::ensure_ffmpeg_init();
        assert!(HwDevices::open(HwAccel::None, None).is_err());
    }

    /// A backend this machine lacks: VAAPI on macOS, VideoToolbox elsewhere.
    fn missing_backend() -> HwAccel {
        if cfg!(target_os = "macos") {
            HwAccel::Vaapi
        } else {
            HwAccel::VideoToolbox
        }
    }

    #[test]
    fn opening_a_missing_backend_fails_with_a_reason() {
        crate::ensure_ffmpeg_init();
        let err = HwDevices::open(missing_backend(), None).err().unwrap();
        assert!(err.contains("could not open"), "{err}");
        assert!(err.contains("this FFmpeg build has no"), "{err}");
    }

    #[test]
    fn a_missing_vaapi_device_is_named_in_the_error() {
        crate::ensure_ffmpeg_init();
        let err = HwDevices::open(HwAccel::Vaapi, Some("/dev/dri/no-such-render-node"))
            .err()
            .unwrap();
        assert!(err.contains("/dev/dri/no-such-render-node"), "{err}");
    }

    #[tokio::test]
    async fn a_backend_that_does_not_work_is_turned_off_at_startup() {
        assert_eq!(check_hwaccel(missing_backend(), None).await, HwAccel::None);
        assert_eq!(check_hwaccel(HwAccel::None, None).await, HwAccel::None);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn videotoolbox_passes_the_startup_check() {
        assert_eq!(
            check_hwaccel(HwAccel::VideoToolbox, None).await,
            HwAccel::VideoToolbox
        );
    }
}
