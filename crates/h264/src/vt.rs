//! Hardware H.264 decoding through VideoToolbox, on macOS and iOS.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFType};
use objc2_core_media::{
    kCMBlockBufferAssureMemoryNowFlag, CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionCreateFromH264ParameterSets,
};
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess, CVImageBuffer,
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetDataSize, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_video_toolbox::{
    kVTInvalidSessionErr, VTDecodeFrameFlags, VTDecodeInfoFlags,
    VTDecompressionOutputCallbackRecord, VTDecompressionSession,
};

use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
use crate::{to_length_prefixed, DecodeError, DecodedFrame, H264Decoder};

type OSStatus = i32;

/// What the output callback leaves behind for the decode call that triggered it.
#[derive(Default)]
struct Output {
    status: OSStatus,
    picture: Option<CFRetained<CVPixelBuffer>>,
}

/// The output callback: keeps the picture VideoToolbox hands over.
///
/// # Safety
///
/// `refcon` must point to a live `Mutex<Output>`; the decoder guarantees that by freeing
/// the mutex only after the session is invalidated.
unsafe extern "C-unwind" fn on_picture(
    refcon: *mut c_void,
    _source_frame_refcon: *mut c_void,
    status: OSStatus,
    _info: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _presentation_time: CMTime,
    _duration: CMTime,
) {
    // SAFETY: `refcon` is the `Mutex<Output>` registered at session creation (see above).
    let output = unsafe { &*refcon.cast::<Mutex<Output>>() };
    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
    output.status = status;
    output.picture = NonNull::new(image).map(|image| {
        // SAFETY: VideoToolbox passes a valid image buffer; retaining it keeps it alive
        // after the callback returns.
        unsafe { CFRetained::retain(image) }
    });
}

/// Decodes with a `VTDecompressionSession`, rebuilt whenever the SPS or PPS changes.
///
/// A slice that arrives before the parameter sets, or before the first IDR since the start
/// or the last [`reset`](H264Decoder::reset), fails with [`DecodeError::NeedKeyframe`].
/// A session the system invalidated (iOS does this when the app is backgrounded) fails with
/// [`DecodeError::SessionLost`] and is dropped; the caller resets and asks for a key frame.
pub struct VtDecoder {
    params: ParameterSets,
    session: Option<CFRetained<VTDecompressionSession>>,
    format: Option<CFRetained<CMFormatDescription>>,
    seen_idr: bool,
    /// The session callback's refcon: a heap allocation from `Box::leak`, so its
    /// address never changes, and no `Box` is moved while the callback holds it. Only
    /// shared references are made from it; [`Drop`] frees it after the session is gone.
    output: NonNull<Mutex<Output>>,
}

// SAFETY: A VTDecompressionSession may be used from any thread as long as only one thread
// uses it at a time, and `&mut self` guarantees that. The format description and the
// retained pixel buffer are immutable CoreFoundation objects, which are thread-safe.
// `output` is owned by the decoder alone and only reached through its `Mutex`.
unsafe impl Send for VtDecoder {}

impl Default for VtDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl VtDecoder {
    pub fn new() -> Self {
        Self {
            params: ParameterSets::new(),
            session: None,
            format: None,
            seen_idr: false,
            output: NonNull::from(Box::leak(Box::<Mutex<Output>>::default())),
        }
    }

    /// The callback's output slot.
    fn output(&self) -> &Mutex<Output> {
        // SAFETY: `output` came from a leaked `Box` and is only freed in `Drop`; the
        // callback makes shared references only, so this one aliases nothing mutable.
        unsafe { self.output.as_ref() }
    }

    /// Tears the session down and forgets its format.
    fn drop_session(&mut self) {
        if let Some(session) = self.session.take() {
            // SAFETY: The session is valid and nothing else uses it; after this it is only
            // released.
            unsafe { session.invalidate() };
        }
        self.format = None;
    }

    /// Builds a format description and session from the remembered SPS and PPS.
    fn create_session(&mut self) -> Result<(), DecodeError> {
        self.drop_session();
        let (Some(sps), Some(pps)) = (self.params.sps(), self.params.pps()) else {
            return Ok(());
        };
        let pointers = [NonNull::from(&sps[0]), NonNull::from(&pps[0])];
        let sizes = [sps.len(), pps.len()];
        let mut format = std::ptr::null();
        // SAFETY: The pointer and size arrays both hold two entries that outlive the call,
        // and `format` is a valid out-pointer. The function copies the parameter sets.
        let status = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                2,
                NonNull::from(&pointers[0]),
                NonNull::from(&sizes[0]),
                4,
                NonNull::from(&mut format),
            )
        };
        let format = NonNull::new(format.cast_mut()).filter(|_| status == 0);
        let Some(format) = format else {
            return Err(DecodeError::Corrupt("the parameter sets are not valid"));
        };
        // SAFETY: The create function returned a +1 reference, which this takes over.
        let format = unsafe { CFRetained::from_raw(format) };

        // Ask for BGRA; everything else (hardware or software, the size) is up to VideoToolbox.
        // SAFETY: CoreVideo defines this constant string for the life of the process.
        let format_key: &CFType = unsafe { kCVPixelBufferPixelFormatTypeKey }.as_ref();
        let bgra = CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32);
        let bgra: &CFType = bgra.as_ref();
        let attributes = CFDictionary::from_slices(&[format_key], &[bgra]);

        let callback = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(on_picture),
            decompressionOutputRefCon: self.output.as_ptr().cast(),
        };
        let mut session = std::ptr::null_mut();
        // SAFETY: `format` and `attributes` are valid; `callback` is copied by the call and
        // its refcon outlives the session (`self.output` is only freed in `Drop`, after
        // `drop_session`); `session` is a valid out-pointer.
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                &format,
                None,
                Some(attributes.as_opaque()),
                &callback,
                NonNull::from(&mut session),
            )
        };
        let Some(session) = NonNull::new(session).filter(|_| status == 0) else {
            return Err(DecodeError::Unsupported(format!(
                "VTDecompressionSessionCreate failed ({status})"
            )));
        };
        // SAFETY: The create function returned a +1 reference, which this takes over.
        self.session = Some(unsafe { CFRetained::from_raw(session) });
        self.format = Some(format);
        self.seen_idr = false;
        Ok(())
    }

    /// Decodes length-prefixed slice data as one sample, returning the picture, if any.
    fn decode_sample(
        &mut self,
        data: &[u8],
    ) -> Result<Option<CFRetained<CVPixelBuffer>>, DecodeError> {
        let (Some(session), Some(format)) = (&self.session, &self.format) else {
            return Err(DecodeError::NeedKeyframe);
        };
        let corrupt = DecodeError::Corrupt("VideoToolbox could not decode the frame");

        let mut block = std::ptr::null_mut();
        // SAFETY: With a null memory block CoreMedia allocates `data.len()` bytes itself;
        // `block` is a valid out-pointer.
        let status = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                std::ptr::null_mut(),
                data.len(),
                None,
                std::ptr::null(),
                0,
                data.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            )
        };
        let Some(block) = NonNull::new(block).filter(|_| status == 0) else {
            return Err(corrupt);
        };
        // SAFETY: The create function returned a +1 reference, which this takes over.
        let block = unsafe { CFRetained::from_raw(block) };
        // SAFETY: `data` is valid for `data.len()` bytes and the block was allocated with
        // exactly that length.
        let status = unsafe {
            CMBlockBuffer::replace_data_bytes(NonNull::from(data).cast(), &block, 0, data.len())
        };
        if status != 0 {
            return Err(corrupt);
        }

        let sizes = [data.len()];
        let mut sample = std::ptr::null_mut();
        // SAFETY: `block` and `format` are valid, one sample of `sizes[0]` bytes fills the
        // block, there are no timing entries, and `sample` is a valid out-pointer.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(format),
                1,
                0,
                std::ptr::null(),
                1,
                sizes.as_ptr(),
                NonNull::from(&mut sample),
            )
        };
        let Some(sample) = NonNull::new(sample).filter(|_| status == 0) else {
            return Err(corrupt);
        };
        // SAFETY: The create function returned a +1 reference, which this takes over.
        let sample = unsafe { CFRetained::from_raw(sample) };

        *self.output().lock().unwrap_or_else(|e| e.into_inner()) = Output::default();
        // SAFETY: The session and sample are valid; there is no per-frame refcon and the
        // info flags out-pointer may be null.
        let status = unsafe {
            session.decode_frame(
                &sample,
                VTDecodeFrameFlags(0),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        // The callback may run on another thread; wait so its result is in place.
        // SAFETY: The session is valid.
        let waited = unsafe { session.wait_for_asynchronous_frames() };
        let output = std::mem::take(&mut *self.output().lock().unwrap_or_else(|e| e.into_inner()));
        if [status, waited, output.status].contains(&kVTInvalidSessionErr) {
            self.drop_session();
            return Err(DecodeError::SessionLost);
        }
        if status != 0 || waited != 0 || output.status != 0 {
            return Err(corrupt);
        }
        Ok(output.picture)
    }
}

/// A pixel buffer's base address, locked for reading until this is dropped, so a panic
/// in the caller's closure still unlocks it.
struct Locked<'a>(&'a CVPixelBuffer);

impl<'a> Locked<'a> {
    fn new(picture: &'a CVPixelBuffer) -> Option<Self> {
        // SAFETY: `picture` is a valid pixel buffer; a successful lock is balanced by the
        // unlock in `Drop`.
        let status =
            unsafe { CVPixelBufferLockBaseAddress(picture, CVPixelBufferLockFlags::ReadOnly) };
        lock_guard(status, || Self(picture))
    }
}

// Constructing the guard commits us to unlocking, even if it is immediately dropped.
fn lock_guard<T>(status: i32, guard: impl FnOnce() -> T) -> Option<T> {
    (status == kCVReturnSuccess).then(guard)
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: Balances the successful lock made in `new`, with the same flags.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

/// How many bytes a packed BGRA picture of this shape spans, if they are consistent:
/// rows of at least `width * 4` bytes, all within the buffer's `data_size`.
fn bgra_len(width: usize, height: usize, stride: usize, data_size: usize) -> Option<usize> {
    let row = width.checked_mul(4)?;
    let len = stride.checked_mul(height)?;
    (stride >= row && len <= data_size).then_some(len)
}

/// Lends the pixels of a BGRA pixel buffer to `f`.
fn with_pixels(
    picture: &CVPixelBuffer,
    f: &mut dyn FnMut(DecodedFrame<'_>),
) -> Result<(), DecodeError> {
    let corrupt = DecodeError::Corrupt("VideoToolbox could not decode the frame");
    if CVPixelBufferGetPixelFormatType(picture) != kCVPixelFormatType_32BGRA
        || CVPixelBufferIsPlanar(picture)
    {
        return Err(DecodeError::Corrupt(
            "VideoToolbox returned pixels that aren't BGRA",
        ));
    }
    let Some(locked) = Locked::new(picture) else {
        return Err(corrupt);
    };
    let width = CVPixelBufferGetWidth(picture);
    let height = CVPixelBufferGetHeight(picture);
    let stride = CVPixelBufferGetBytesPerRow(picture);
    let base = CVPixelBufferGetBaseAddress(picture).cast::<u8>();
    let len = bgra_len(width, height, stride, CVPixelBufferGetDataSize(picture));
    let (Some(len), false, Ok(w), Ok(h)) = (
        len,
        base.is_null(),
        u32::try_from(width),
        u32::try_from(height),
    ) else {
        return Err(corrupt);
    };
    // SAFETY: The buffer is a packed (not planar) 32BGRA one, checked above, whose base
    // address stays locked while `locked` lives, which outlasts `bgra`. It then points to
    // `CVPixelBufferGetDataSize` readable bytes, and `len` (`stride * height`, computed
    // without overflow) is no more than that.
    let bgra = unsafe { std::slice::from_raw_parts(base, len) };
    f(DecodedFrame {
        width: w,
        height: h,
        stride,
        bgra,
    });
    drop(locked);
    Ok(())
}

impl H264Decoder for VtDecoder {
    fn decode(
        &mut self,
        au: &[u8],
        f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        let nals = nal_units(au);
        if self.params.update(&nals) {
            // A failed setup must not leave the rejected pair marked current.
            self.create_session().inspect_err(|_| self.reset())?;
        }
        // The same rules as the stand-in decoder: no slice decodes before an IDR.
        let mut slices = Vec::new();
        for nal in &nals {
            match nal_type(nal) {
                NAL_IDR => self.seen_idr = true,
                NAL_SLICE if !self.seen_idr => return Err(DecodeError::NeedKeyframe),
                NAL_SLICE => {}
                _ => continue,
            }
            slices.push(*nal);
        }
        if slices.is_empty() {
            return Ok(false);
        }
        if self.session.is_none() {
            return Err(DecodeError::NeedKeyframe);
        }
        // One access unit is one picture, so its slices go in as one sample.
        let Some(picture) = self.decode_sample(&to_length_prefixed(&slices))? else {
            return Ok(false);
        };
        with_pixels(&picture, f)?;
        Ok(true)
    }

    fn reset(&mut self) {
        self.drop_session();
        self.params.clear();
        self.seen_idr = false;
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        self.drop_session();
        // SAFETY: `output` came from `Box::leak` in `new` and is freed only here. The
        // session that held it as its refcon was invalidated just above, so no callback
        // can reach it any more, and no reference made by `output()` outlives `&self`.
        drop(unsafe { Box::from_raw(self.output.as_ptr()) });
    }
}

#[cfg(test)]
mod tests {
    use super::{bgra_len, kCVReturnSuccess, lock_guard};

    #[test]
    fn only_a_successful_lock_creates_an_unlock_guard() {
        assert!(lock_guard(-1, || panic!("guard for failed lock")).is_none());
        assert_eq!(lock_guard(kCVReturnSuccess, || 42), Some(42));
    }

    #[test]
    fn a_picture_must_fit_its_buffer() {
        assert_eq!(bgra_len(320, 240, 1280, 1280 * 240), Some(1280 * 240));
        // Padded rows are fine.
        assert_eq!(bgra_len(320, 240, 1344, 1344 * 240 + 64), Some(1344 * 240));
        // Rows too short for the width, a buffer too small, and overflow are not.
        assert_eq!(bgra_len(320, 240, 1279, usize::MAX), None);
        assert_eq!(bgra_len(320, 240, 1280, 1280 * 240 - 1), None);
        assert_eq!(bgra_len(usize::MAX, 1, usize::MAX, usize::MAX), None);
        assert_eq!(bgra_len(1, usize::MAX, 8, usize::MAX), None);
    }
}
