//! H.264 decoding with the system's FFmpeg (`libavcodec`), loaded at run time.
//!
//! Halo doesn't link FFmpeg or ship a decoder of its own here: it uses the library
//! the Linux distribution provides, so the distribution decides whether H.264 is
//! there (Fedora's default build leaves it out). When it isn't, [`FfmpegDecoder::new`]
//! fails and the caller falls back to OpenH264.
//!
//! Only `libavcodec` is opened; `libavutil`'s functions are looked up through it, so
//! they come from the copy it was built against. The one structure read directly is
//! the start of `AVFrame` (`data`, `linesize`, `width`, `height`, `format`), which has
//! kept its layout through every major version accepted here. Options are set by
//! name and packets built with `av_packet_from_data`, so nothing is written into
//! FFmpeg's structures.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::{Arc, OnceLock};

use libloading::Library;

use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
use crate::sps::parse_sps;
use crate::yuv::{self, Planes};
use crate::{DecodeError, DecodedFrame, H264Decoder};

/// `libavcodec` major versions whose `AVFrame` start is known (FFmpeg 4 to 9).
const MAJORS: std::ops::RangeInclusive<u32> = 58..=63;
const AV_CODEC_ID_H264: c_int = 27;
const AV_PIX_FMT_YUV420P: c_int = 0;
const AV_PIX_FMT_YUVJ420P: c_int = 12;
const AV_INPUT_BUFFER_PADDING_SIZE: usize = 64;
const AV_LOG_QUIET: c_int = -8;
/// `AVERROR(EAGAIN)` on Linux.
const AVERROR_EAGAIN: c_int = -11;
/// `AVERROR_EOF`: `-MKTAG('E', 'O', 'F', ' ')`.
const AVERROR_EOF: c_int = -0x2046_4F45;

/// The start of FFmpeg's `AVFrame`; the rest is never touched.
#[repr(C)]
struct FrameHead {
    data: [*mut u8; 8],
    linesize: [c_int; 8],
    extended_data: *mut *mut u8,
    width: c_int,
    height: c_int,
    nb_samples: c_int,
    format: c_int,
}

type Ptr = *mut c_void;

/// The functions Halo calls, resolved once.
struct Api {
    avcodec_find_decoder: unsafe extern "C" fn(c_int) -> *const c_void,
    avcodec_alloc_context3: unsafe extern "C" fn(*const c_void) -> Ptr,
    avcodec_open2: unsafe extern "C" fn(Ptr, *const c_void, *mut Ptr) -> c_int,
    avcodec_free_context: unsafe extern "C" fn(*mut Ptr),
    avcodec_send_packet: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    avcodec_receive_frame: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    avcodec_flush_buffers: unsafe extern "C" fn(Ptr),
    av_packet_alloc: unsafe extern "C" fn() -> Ptr,
    av_packet_free: unsafe extern "C" fn(*mut Ptr),
    av_packet_from_data: unsafe extern "C" fn(Ptr, *mut u8, c_int) -> c_int,
    av_packet_unref: unsafe extern "C" fn(Ptr),
    av_frame_alloc: unsafe extern "C" fn() -> Ptr,
    av_frame_free: unsafe extern "C" fn(*mut Ptr),
    av_frame_unref: unsafe extern "C" fn(Ptr),
    av_malloc: unsafe extern "C" fn(usize) -> Ptr,
    av_free: unsafe extern "C" fn(Ptr),
    av_opt_set: unsafe extern "C" fn(Ptr, *const c_char, *const c_char, c_int) -> c_int,
    /// Keeps the functions above valid.
    _library: Library,
}

// SAFETY: the function pointers are plain C functions FFmpeg documents as callable
// from any thread (each context is used by one thread at a time, see below).
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

impl Api {
    fn load() -> Result<Self, String> {
        let names = MAJORS
            .rev()
            .map(|m| format!("libavcodec.so.{m}"))
            .chain(["libavcodec.so".to_owned()]);
        let mut last = String::from("no libavcodec found");
        for name in names {
            // SAFETY: loading libavcodec runs only its own initialisers, which have
            // no preconditions.
            match unsafe { Library::new(&name) } {
                Ok(library) => return Self::resolve(library),
                Err(e) => last = format!("{name}: {e}"),
            }
        }
        Err(last)
    }

    fn resolve(library: Library) -> Result<Self, String> {
        macro_rules! sym {
            ($name:ident) => {
                // SAFETY: the type is the function's C signature, as FFmpeg's headers
                // declare it for every major version in `MAJORS`; the pointer stays
                // valid while `_library` keeps the library loaded.
                *unsafe { library.get(concat!(stringify!($name), "\0").as_bytes()) }
                    .map_err(|e| format!("{}: {e}", stringify!($name)))?
            };
        }
        let avcodec_version: unsafe extern "C" fn() -> c_uint = sym!(avcodec_version);
        // SAFETY: `avcodec_version` takes nothing and only returns a constant.
        let major = unsafe { avcodec_version() } >> 16;
        if !MAJORS.contains(&major) {
            return Err(format!(
                "libavcodec {major} isn't a version Halo knows (it reads {}–{})",
                MAJORS.start(),
                MAJORS.end()
            ));
        }
        let av_log_set_level: unsafe extern "C" fn(c_int) = sym!(av_log_set_level);
        // SAFETY: sets a global level; corrupt input would otherwise spam stderr.
        unsafe { av_log_set_level(AV_LOG_QUIET) };
        Ok(Self {
            avcodec_find_decoder: sym!(avcodec_find_decoder),
            avcodec_alloc_context3: sym!(avcodec_alloc_context3),
            avcodec_open2: sym!(avcodec_open2),
            avcodec_free_context: sym!(avcodec_free_context),
            avcodec_send_packet: sym!(avcodec_send_packet),
            avcodec_receive_frame: sym!(avcodec_receive_frame),
            avcodec_flush_buffers: sym!(avcodec_flush_buffers),
            av_packet_alloc: sym!(av_packet_alloc),
            av_packet_free: sym!(av_packet_free),
            av_packet_from_data: sym!(av_packet_from_data),
            av_packet_unref: sym!(av_packet_unref),
            av_frame_alloc: sym!(av_frame_alloc),
            av_frame_free: sym!(av_frame_free),
            av_frame_unref: sym!(av_frame_unref),
            av_malloc: sym!(av_malloc),
            av_free: sym!(av_free),
            av_opt_set: sym!(av_opt_set),
            _library: library,
        })
    }

    /// The process-wide copy, loaded on first use.
    fn get() -> Result<Arc<Self>, String> {
        static API: OnceLock<Result<Arc<Api>, String>> = OnceLock::new();
        API.get_or_init(|| Self::load().map(Arc::new)).clone()
    }
}

/// Decodes Annex-B access units with the system's FFmpeg, to BGRA. Follows the same
/// rules as the other decoders: a slice before an SPS, or before the first IDR since
/// construction or the last [`reset`](H264Decoder::reset), fails with
/// [`DecodeError::NeedKeyframe`], and so does the first slice after FFmpeg rejects one.
pub struct FfmpegDecoder {
    api: Arc<Api>,
    context: Ptr,
    packet: Ptr,
    frame: Ptr,
    params: ParameterSets,
    seen_idr: bool,
    pixels: Vec<u8>,
}

// SAFETY: the context, packet and frame belong to this decoder alone and are only
// used through `&mut self`, so from one thread at a time, as FFmpeg requires.
unsafe impl Send for FfmpegDecoder {}

fn unsupported(message: impl Into<String>) -> DecodeError {
    DecodeError::Unsupported(message.into())
}

impl FfmpegDecoder {
    /// Opens FFmpeg's H.264 decoder, or fails if there's no FFmpeg Halo can use or it
    /// has no H.264 decoder.
    pub fn new() -> Result<Self, DecodeError> {
        let api = Api::get().map_err(|e| unsupported(format!("FFmpeg: {e}")))?;
        // SAFETY: each call follows FFmpeg's documented contract; every object is
        // checked for null and freed on the failure paths (`Drop` frees the rest).
        unsafe {
            let codec = (api.avcodec_find_decoder)(AV_CODEC_ID_H264);
            if codec.is_null() {
                return Err(unsupported("this FFmpeg has no H.264 decoder"));
            }
            let decoder = Self {
                context: (api.avcodec_alloc_context3)(codec),
                packet: (api.av_packet_alloc)(),
                frame: (api.av_frame_alloc)(),
                api,
                params: ParameterSets::new(),
                seen_idr: false,
                pixels: Vec::new(),
            };
            if decoder.context.is_null() || decoder.packet.is_null() || decoder.frame.is_null() {
                return Err(unsupported("FFmpeg couldn't allocate a decoder"));
            }
            // Pictures out as soon as they're decoded, on this thread: a remote
            // screen wants each frame now, not a frame later.
            (decoder.api.av_opt_set)(
                decoder.context,
                c"flags".as_ptr(),
                c"+low_delay".as_ptr(),
                0,
            );
            (decoder.api.av_opt_set)(decoder.context, c"threads".as_ptr(), c"1".as_ptr(), 0);
            if (decoder.api.avcodec_open2)(decoder.context, codec, std::ptr::null_mut()) < 0 {
                return Err(unsupported("FFmpeg couldn't open its H.264 decoder"));
            }
            Ok(decoder)
        }
    }

    /// Hands `au` to FFmpeg; `false` if it rejected it.
    fn send(&mut self, au: &[u8]) -> Result<bool, DecodeError> {
        let size =
            c_int::try_from(au.len()).map_err(|_| DecodeError::Corrupt("access unit too large"))?;
        // SAFETY: the buffer is allocated with FFmpeg's padding, filled, and handed to
        // the packet, which then owns it (or it is freed here if that fails). The
        // packet is unreferenced after sending, as `avcodec_send_packet` expects.
        unsafe {
            let buffer = (self.api.av_malloc)(au.len() + AV_INPUT_BUFFER_PADDING_SIZE).cast::<u8>();
            if buffer.is_null() {
                return Err(DecodeError::Corrupt("out of memory"));
            }
            std::ptr::copy_nonoverlapping(au.as_ptr(), buffer, au.len());
            std::ptr::write_bytes(buffer.add(au.len()), 0, AV_INPUT_BUFFER_PADDING_SIZE);
            if (self.api.av_packet_from_data)(self.packet, buffer, size) < 0 {
                (self.api.av_free)(buffer.cast());
                return Err(DecodeError::Corrupt("out of memory"));
            }
            let sent = (self.api.avcodec_send_packet)(self.context, self.packet);
            (self.api.av_packet_unref)(self.packet);
            Ok(sent >= 0)
        }
    }

    /// Calls `f` with each picture FFmpeg has ready; returns how many.
    fn receive(&mut self, f: &mut dyn FnMut(DecodedFrame<'_>)) -> Result<usize, DecodeError> {
        let mut produced = 0;
        loop {
            // SAFETY: `frame` is this decoder's own; FFmpeg fills it or returns an error.
            let got = unsafe { (self.api.avcodec_receive_frame)(self.context, self.frame) };
            if got == AVERROR_EAGAIN || got == AVERROR_EOF {
                return Ok(produced);
            }
            if got < 0 {
                return Err(DecodeError::Corrupt("FFmpeg could not decode the picture"));
            }
            let converted = self.convert();
            // SAFETY: done with the frame's buffers; unref returns them to FFmpeg.
            unsafe { (self.api.av_frame_unref)(self.frame) };
            let (width, height) = converted?;
            f(DecodedFrame {
                width,
                height,
                stride: width as usize * 4,
                bgra: &self.pixels,
            });
            produced += 1;
        }
    }

    /// Converts the frame FFmpeg just returned into `pixels`.
    fn convert(&mut self) -> Result<(u32, u32), DecodeError> {
        // SAFETY: `frame` is a valid AVFrame whose leading fields match `FrameHead`
        // (checked by version at load), holding a decoded picture until unreferenced.
        let head = unsafe { &*self.frame.cast::<FrameHead>() };
        let full_range = match head.format {
            AV_PIX_FMT_YUV420P => false,
            AV_PIX_FMT_YUVJ420P => true,
            _ => {
                return Err(unsupported(
                    "FFmpeg decoded to a pixel format Halo can't show",
                ))
            }
        };
        let (Ok(width), Ok(height)) = (usize::try_from(head.width), usize::try_from(head.height))
        else {
            return Err(DecodeError::Corrupt("FFmpeg returned a negative size"));
        };
        if width == 0 || height == 0 || head.data[..3].iter().any(|p| p.is_null()) {
            return Err(DecodeError::Corrupt("FFmpeg returned an empty picture"));
        }
        let strides: Vec<usize> = head.linesize[..3]
            .iter()
            .map(|&s| usize::try_from(s).unwrap_or(0))
            .collect();
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        if strides[0] < width || strides[1] < cw || strides[2] < cw {
            return Err(DecodeError::Corrupt("FFmpeg returned unexpected strides"));
        }
        // SAFETY: each plane holds `linesize * rows` bytes for a 4:2:0 picture of
        // this size, and stays valid until the frame is unreferenced, after this.
        let plane = |i: usize, rows: usize| unsafe {
            std::slice::from_raw_parts(head.data[i].cast_const(), strides[i] * rows)
        };
        let planes = Planes {
            width,
            height,
            y: plane(0, height),
            u: plane(1, ch),
            v: plane(2, ch),
            y_stride: strides[0],
            u_stride: strides[1],
            v_stride: strides[2],
            full_range,
        };
        self.pixels.resize(width * height * 4, 0);
        yuv::to_bgra(&planes, &mut self.pixels);
        let size =
            |n: usize| u32::try_from(n).map_err(|_| DecodeError::Corrupt("picture too large"));
        Ok((size(width)?, size(height)?))
    }
}

impl H264Decoder for FfmpegDecoder {
    fn decode(
        &mut self,
        au: &[u8],
        f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        let nals = nal_units(au);
        if nals.is_empty() {
            return if au.is_empty() {
                Ok(false)
            } else {
                Err(DecodeError::Corrupt("no Annex-B start code"))
            };
        }
        if self.params.update(&nals) {
            if let Some(sps) = self.params.sps() {
                parse_sps(sps)?;
            }
        }
        let mut has_slice = false;
        for nal in &nals {
            match nal_type(nal) {
                NAL_IDR => {
                    self.seen_idr = true;
                    has_slice = true;
                }
                NAL_SLICE if !self.seen_idr || self.params.sps().is_none() => {
                    return Err(DecodeError::NeedKeyframe);
                }
                NAL_SLICE => has_slice = true,
                _ => {}
            }
        }
        if !self.send(au)? {
            self.seen_idr = false;
            return Err(DecodeError::Corrupt("FFmpeg rejected the data"));
        }
        // Parameter sets alone teach FFmpeg the stream but make no picture.
        let produced = self.receive(f)?;
        Ok(has_slice && produced > 0)
    }

    fn reset(&mut self) {
        self.params.clear();
        self.seen_idr = false;
        // SAFETY: the context is open; flushing drops its references to old pictures.
        unsafe { (self.api.avcodec_flush_buffers)(self.context) };
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        // SAFETY: each free function takes a pointer to the owner's pointer, accepts
        // null, and clears it, so nothing is freed twice.
        unsafe {
            (self.api.av_frame_free)(&mut self.frame);
            (self.api.av_packet_free)(&mut self.packet);
            (self.api.avcodec_free_context)(&mut self.context);
        }
    }
}
