use std::{
    ffi::{c_char, c_void},
    ptr, slice,
    sync::Arc,
};

use crate::{TransferFunction, VideoFrame, VideoPixels, YuvColorTransform};

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTIsHardwareDecodeSupported(codec_type: OSType) -> bool;
    #[cfg(target_os = "macos")]
    fn VTRegisterSupplementalVideoDecoderIfAvailable(codec_type: OSType);
}

pub(in crate::platform) fn hardware_decode_supported(codec_type: OSType) -> bool {
    let supported = unsafe { VTIsHardwareDecodeSupported(codec_type) };
    #[cfg(target_os = "macos")]
    if supported && codec_type == u32::from_be_bytes(*b"vp09") {
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(codec_type) });
    }
    supported
}

/// Synchronous VideoToolbox video decoder.
///
/// All CoreFoundation/CoreMedia/CoreVideo/VideoToolbox references are private to this module.
/// `decode` and `finish` return owned `VideoFrame`s.
pub(in crate::platform) struct VideoToolboxDecoder {
    session: VTDecompressionSessionRef,
    format_description: CMVideoFormatDescriptionRef,
    callback_context: Box<CallbackContext>,
}

impl VideoToolboxDecoder {
    pub(in crate::platform) fn new(
        width: u32,
        height: u32,
        codec_type: OSType,
        atom: &str,
        description: &[u8],
        depth: u8,
    ) -> Result<Self, String> {
        let format_description =
            create_format_description(width, height, codec_type, atom, description)?;
        Self::from_format(format_description, depth)
    }

    pub(in crate::platform) fn from_parameter_sets(
        hevc: bool,
        sets: &[Vec<u8>],
        depth: u8,
    ) -> Result<Self, String> {
        let pointers: Vec<_> = sets.iter().map(|v| v.as_ptr()).collect();
        let sizes: Vec<_> = sets.iter().map(Vec::len).collect();
        let mut format = ptr::null_mut();
        let status = unsafe {
            if hevc {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    kCFAllocatorDefault,
                    sets.len(),
                    pointers.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    ptr::null(),
                    &mut format,
                )
            } else {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    kCFAllocatorDefault,
                    sets.len(),
                    pointers.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut format,
                )
            }
        };
        if status != 0 || format.is_null() {
            return Err(format!("CoreMedia parameter-set format failed: {status}"));
        }
        Self::from_format(format, depth)
    }

    fn from_format(
        format_description: CMVideoFormatDescriptionRef,
        depth: u8,
    ) -> Result<Self, String> {
        let mut callback_context = Box::new(CallbackContext::default());
        let callback_ref_con = (&mut *callback_context as *mut CallbackContext).cast();

        let result = create_decoder(format_description, callback_ref_con, depth);
        let session = match result {
            Ok(value) => value,
            Err(error) => {
                unsafe { cf_release(format_description.cast_const()) };
                return Err(error);
            }
        };

        Ok(Self {
            session,
            format_description,
            callback_context,
        })
    }

    /// Submit one compressed video sample.
    ///
    /// A vector is returned rather than a single frame because VideoToolbox is allowed to emit more
    /// than one output callback while processing a sample. With the current synchronous/low-latency
    /// path this is normally exactly one frame.
    pub(in crate::platform) fn decode(
        &mut self,
        packet: &[u8],
        pts: i64,
        duration: i64,
        time_base_numer: u32,
        time_base_denom: u32,
    ) -> Result<Vec<VideoFrame>, String> {
        self.callback_context.prepare();

        let pts = timestamp_to_cm_time(pts, time_base_numer, time_base_denom)?;
        let duration = timestamp_to_cm_time(duration, time_base_numer, time_base_denom)?;
        let sample = create_sample_buffer(packet, self.format_description, pts, duration)?;

        let mut info_flags: VTDecodeInfoFlags = 0;
        let status = unsafe {
            VTDecompressionSessionDecodeFrame(
                self.session,
                sample,
                0, // synchronous; intentionally no async/temporal-processing flags
                ptr::null_mut(),
                &mut info_flags,
            )
        };

        unsafe { cf_release(sample.cast_const()) };
        check_status(status, "VTDecompressionSessionDecodeFrame")?;
        self.callback_context.take_result()
    }

    /// Drain any delayed output before end-of-stream.
    pub(in crate::platform) fn finish(&mut self) -> Result<Vec<VideoFrame>, String> {
        self.callback_context.prepare();

        check_status(
            unsafe { VTDecompressionSessionFinishDelayedFrames(self.session) },
            "VTDecompressionSessionFinishDelayedFrames",
        )?;
        check_status(
            unsafe { VTDecompressionSessionWaitForAsynchronousFrames(self.session) },
            "VTDecompressionSessionWaitForAsynchronousFrames",
        )?;

        self.callback_context.take_result()
    }
}

impl Drop for VideoToolboxDecoder {
    fn drop(&mut self) {
        unsafe {
            VTDecompressionSessionInvalidate(self.session);
            cf_release(self.session.cast_const());
            cf_release(self.format_description.cast_const());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputPixelFormat {
    P010,
    P010Full,
    Nv12,
    Nv12Full,
    I420,
}

impl OutputPixelFormat {
    const fn ostype(self) -> OSType {
        match self {
            Self::P010 => u32::from_be_bytes(*b"x420"),
            Self::P010Full => u32::from_be_bytes(*b"xf20"),
            Self::Nv12 => K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_VIDEO_RANGE,
            Self::Nv12Full => K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_FULL_RANGE,
            Self::I420 => K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_PLANAR,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::P010 => "P010 / x420",
            Self::P010Full => "P010 / xf20",
            Self::Nv12 => "NV12 / 420v",
            Self::Nv12Full => "NV12 / 420f",
            Self::I420 => "I420 / y420",
        }
    }
}

#[derive(Default)]
struct CallbackContext {
    frames: Vec<VideoFrame>,
    error: Option<String>,
}

impl CallbackContext {
    fn prepare(&mut self) {
        self.frames.clear();
        self.error = None;
    }

    fn take_result(&mut self) -> Result<Vec<VideoFrame>, String> {
        if let Some(error) = self.error.take() {
            self.frames.clear();
            return Err(error);
        }
        Ok(std::mem::take(&mut self.frames))
    }
}

unsafe extern "C" fn output_callback(
    decompression_output_ref_con: *mut c_void,
    _source_frame_ref_con: *mut c_void,
    status: OSStatus,
    _info_flags: VTDecodeInfoFlags,
    image_buffer: CVImageBufferRef,
    presentation_time_stamp: CMTime,
    _presentation_duration: CMTime,
) {
    if decompression_output_ref_con.is_null() {
        return;
    }

    // SAFETY: the pointer is created from the Box<CallbackContext> owned by
    // VideoToolboxDecoder and the decoder uses synchronous decompression. The Box lives until after
    // the VT session has been invalidated.
    let context = unsafe { &mut *decompression_output_ref_con.cast::<CallbackContext>() };

    if status != NO_ERR {
        context.error = Some(format!(
            "VideoToolbox output callback failed: OSStatus {status}"
        ));
        return;
    }
    if image_buffer.is_null() {
        context.error = Some("VideoToolbox output callback returned a null image buffer".into());
        return;
    }

    let pixel_buffer = image_buffer as CVPixelBufferRef;
    match unsafe { copy_pixel_buffer(pixel_buffer, presentation_time_stamp) } {
        Ok(frame) => context.frames.push(frame),
        Err(error) => context.error = Some(error),
    }
}

unsafe fn copy_pixel_buffer(
    pixel_buffer: CVPixelBufferRef,
    presentation_time_stamp: CMTime,
) -> Result<VideoFrame, String> {
    let pixel_format = unsafe { CVPixelBufferGetPixelFormatType(pixel_buffer) };
    let width = usize_to_u32(
        unsafe { CVPixelBufferGetWidth(pixel_buffer) },
        "frame width",
    )?;
    let height = usize_to_u32(
        unsafe { CVPixelBufferGetHeight(pixel_buffer) },
        "frame height",
    )?;
    let plane_count = unsafe { CVPixelBufferGetPlaneCount(pixel_buffer) };
    let timestamp = cm_time_to_timestamp(presentation_time_stamp)?;

    let wide = pixel_format == u32::from_be_bytes(*b"x420")
        || pixel_format == u32::from_be_bytes(*b"xf20");
    let limited_range = match pixel_format {
        value if value == u32::from_be_bytes(*b"x420") => true,
        value if value == u32::from_be_bytes(*b"xf20") => false,
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_FULL_RANGE => false,
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_VIDEO_RANGE
        | K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_PLANAR => true,
        _ => {
            return Err(format!(
                "unsupported VideoToolbox output pixel format {} (0x{pixel_format:08x})",
                fourcc(pixel_format)
            ));
        }
    };

    let (kr, kb) = unsafe { pixel_buffer_luma_coefficients(pixel_buffer) }?;
    let transfer = unsafe { pixel_buffer_transfer(pixel_buffer) }?;
    let primaries = unsafe { copy_attachment(pixel_buffer, kCVImageBufferColorPrimariesKey) };
    let bt2020 = primaries.is_some_and(
        |value| unsafe { CFEqual(value, kCVImageBufferColorPrimaries_ITU_R_2020) } != 0,
    );
    if let Some(value) = primaries {
        unsafe { cf_release(value) };
    }
    let color_transform = YuvColorTransform::from_luma_coefficients_depth(
        kr,
        kb,
        limited_range,
        if wide { 10 } else { 8 },
    )
    .with_bt2020_primaries(bt2020);

    check_cv_return(
        unsafe { CVPixelBufferLockBaseAddress(pixel_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) },
        "CVPixelBufferLockBaseAddress",
    )?;

    let result = match pixel_format {
        _ if wide => unsafe {
            copy_nv12(
                pixel_buffer,
                timestamp,
                width,
                height,
                color_transform,
                transfer,
                plane_count,
            )
            .map(|mut frame| {
                if let VideoPixels::Nv12Strided {
                    planes,
                    uv_offset,
                    y_stride,
                    uv_stride,
                } = frame.pixels
                {
                    frame.pixels = VideoPixels::P010 {
                        planes,
                        uv_offset,
                        y_stride,
                        uv_stride,
                    };
                }
                frame
            })
        },
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_VIDEO_RANGE
        | K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_FULL_RANGE => unsafe {
            copy_nv12(
                pixel_buffer,
                timestamp,
                width,
                height,
                color_transform,
                transfer,
                plane_count,
            )
        },
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_PLANAR => unsafe {
            copy_i420(
                pixel_buffer,
                timestamp,
                width,
                height,
                color_transform,
                transfer,
                plane_count,
            )
        },
        _ => unreachable!(),
    };

    let unlock =
        unsafe { CVPixelBufferUnlockBaseAddress(pixel_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) };
    if unlock != K_CV_RETURN_SUCCESS {
        return Err(format!(
            "CVPixelBufferUnlockBaseAddress failed: CVReturn {unlock}"
        ));
    }

    result
}

unsafe fn copy_nv12(
    pixel_buffer: CVPixelBufferRef,
    timestamp: i64,
    width: u32,
    height: u32,
    color_transform: YuvColorTransform,
    transfer: TransferFunction,
    plane_count: usize,
) -> Result<VideoFrame, String> {
    if plane_count != 2 {
        return Err(format!(
            "invalid NV12 CVPixelBuffer: expected 2 planes, got {plane_count}"
        ));
    }

    let chroma_width = usize_to_u32(
        unsafe { CVPixelBufferGetWidthOfPlane(pixel_buffer, 1) },
        "NV12 chroma width",
    )?;
    let chroma_height = usize_to_u32(
        unsafe { CVPixelBufferGetHeightOfPlane(pixel_buffer, 1) },
        "NV12 chroma height",
    )?;
    let y_stride = unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 0) };
    let uv_stride = unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 1) };
    let y_ptr = unsafe { CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 0) }.cast::<u8>();
    let uv_ptr = unsafe { CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 1) }.cast::<u8>();
    if y_ptr.is_null() || uv_ptr.is_null() {
        return Err("NV12 CVPixelBuffer has a null plane base address".into());
    }

    let y_len = checked_plane_len(y_stride, height, "NV12 Y plane")?;
    let uv_len = checked_plane_len(uv_stride, chroma_height, "NV12 UV plane")?;
    let uv_offset = y_len;
    // The pixel buffer remains locked while its planes are copied into their final allocation.
    let planes = copy_planes(&[unsafe { slice::from_raw_parts(y_ptr, y_len) }, unsafe {
        slice::from_raw_parts(uv_ptr, uv_len)
    }])?;

    Ok(VideoFrame {
        timestamp,
        width,
        height,
        chroma_width,
        chroma_height,
        color_transform,
        transfer,
        pixels: VideoPixels::Nv12Strided {
            planes,
            uv_offset,
            y_stride: usize_to_u32(y_stride, "NV12 Y stride")?,
            uv_stride: usize_to_u32(uv_stride, "NV12 UV stride")?,
        },
    })
}

unsafe fn copy_i420(
    pixel_buffer: CVPixelBufferRef,
    timestamp: i64,
    width: u32,
    height: u32,
    color_transform: YuvColorTransform,
    transfer: TransferFunction,
    plane_count: usize,
) -> Result<VideoFrame, String> {
    if plane_count != 3 {
        return Err(format!(
            "invalid I420 CVPixelBuffer: expected 3 planes, got {plane_count}"
        ));
    }

    let chroma_width = usize_to_u32(
        unsafe { CVPixelBufferGetWidthOfPlane(pixel_buffer, 1) },
        "I420 chroma width",
    )?;
    let chroma_height = usize_to_u32(
        unsafe { CVPixelBufferGetHeightOfPlane(pixel_buffer, 1) },
        "I420 chroma height",
    )?;
    let v_width = unsafe { CVPixelBufferGetWidthOfPlane(pixel_buffer, 2) };
    let v_height = unsafe { CVPixelBufferGetHeightOfPlane(pixel_buffer, 2) };
    if v_width != chroma_width as usize || v_height != chroma_height as usize {
        return Err(format!(
            "invalid I420 CVPixelBuffer: U plane is {chroma_width}x{chroma_height}, V plane is {v_width}x{v_height}"
        ));
    }

    let y_stride = unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 0) };
    let u_stride = unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 1) };
    let v_stride = unsafe { CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 2) };
    if u_stride != v_stride {
        return Err(format!(
            "unsupported I420 CVPixelBuffer: U stride {u_stride} differs from V stride {v_stride}"
        ));
    }

    let y_ptr = unsafe { CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 0) }.cast::<u8>();
    let u_ptr = unsafe { CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 1) }.cast::<u8>();
    let v_ptr = unsafe { CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 2) }.cast::<u8>();
    if y_ptr.is_null() || u_ptr.is_null() || v_ptr.is_null() {
        return Err("I420 CVPixelBuffer has a null plane base address".into());
    }

    let y_len = checked_plane_len(y_stride, height, "I420 Y plane")?;
    let u_len = checked_plane_len(u_stride, chroma_height, "I420 U plane")?;
    let v_len = checked_plane_len(v_stride, chroma_height, "I420 V plane")?;
    let u_offset = y_len;
    let v_offset = y_len
        .checked_add(u_len)
        .ok_or_else(|| "I420 V offset overflow".to_string())?;
    let planes = copy_planes(&[
        unsafe { slice::from_raw_parts(y_ptr, y_len) },
        unsafe { slice::from_raw_parts(u_ptr, u_len) },
        unsafe { slice::from_raw_parts(v_ptr, v_len) },
    ])?;

    Ok(VideoFrame {
        timestamp,
        width,
        height,
        chroma_width,
        chroma_height,
        color_transform,
        transfer,
        pixels: VideoPixels::I420Strided {
            planes,
            u_offset,
            v_offset,
            y_stride: usize_to_u32(y_stride, "I420 Y stride")?,
            chroma_stride: usize_to_u32(u_stride, "I420 chroma stride")?,
        },
    })
}

/// Preserve plane padding for GPU uploads without a staging Vec or a second frame-sized copy.
fn copy_planes(planes: &[&[u8]]) -> Result<Arc<[u8]>, String> {
    let total_len = planes.iter().try_fold(0usize, |len, plane| {
        len.checked_add(plane.len())
            .filter(|len| *len <= isize::MAX as usize)
            .ok_or_else(|| "VideoToolbox frame allocation size overflow".to_string())
    })?;
    let mut storage = Arc::<[u8]>::new_uninit_slice(total_len);
    let mut remaining =
        Arc::get_mut(&mut storage).expect("new VideoToolbox frame allocation has a single owner");
    for plane in planes {
        let (destination, tail) = remaining.split_at_mut(plane.len());
        destination.write_copy_of_slice(plane);
        remaining = tail;
    }
    // SAFETY: the plane lengths sum to total_len, and every byte was initialized above.
    Ok(unsafe { storage.assume_init() })
}

unsafe fn pixel_buffer_luma_coefficients(
    pixel_buffer: CVPixelBufferRef,
) -> Result<(f32, f32), String> {
    let value = unsafe { copy_attachment(pixel_buffer, kCVImageBufferYCbCrMatrixKey) };
    let Some(value) = value else {
        return Ok((0.2126, 0.0722)); // unspecified -> BT.709, same policy as native backend
    };

    let result = if unsafe { CFEqual(value, kCVImageBufferYCbCrMatrix_ITU_R_601_4) } != 0 {
        Ok((0.299, 0.114))
    } else if unsafe { CFEqual(value, kCVImageBufferYCbCrMatrix_SMPTE_240M_1995) } != 0 {
        Ok((0.2122, 0.0865))
    } else if unsafe { CFEqual(value, kCVImageBufferYCbCrMatrix_ITU_R_2020) } != 0 {
        Ok((0.2627, 0.0593))
    } else {
        // 709, P3 matrix values not explicitly handled, or unknown -> BT.709.
        Ok((0.2126, 0.0722))
    };

    unsafe { cf_release(value) };
    result
}

unsafe fn pixel_buffer_transfer(
    pixel_buffer: CVPixelBufferRef,
) -> Result<TransferFunction, String> {
    let value = unsafe { copy_attachment(pixel_buffer, kCVImageBufferTransferFunctionKey) };
    let Some(value) = value else {
        return Ok(TransferFunction::Bt1886);
    };

    let result = if unsafe { CFEqual(value, kCVImageBufferTransferFunction_sRGB) } != 0 {
        Ok(TransferFunction::Srgb)
    } else if unsafe { CFEqual(value, kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ) } != 0 {
        Ok(TransferFunction::Pq)
    } else if unsafe { CFEqual(value, kCVImageBufferTransferFunction_ITU_R_2100_HLG) } != 0 {
        Ok(TransferFunction::Hlg)
    } else if unsafe { CFEqual(value, kCVImageBufferTransferFunction_SMPTE_ST_428_1) } != 0 {
        Err("unsupported VideoToolbox transfer function: SMPTE ST 428-1 (HDR/log transfer is not implemented)".into())
    } else {
        // ITU-R 709/2020, SMPTE 240M, unspecified, and other SDR video curves follow the
        // existing Hiraku native-backend policy and use the BT.1886 display transfer.
        Ok(TransferFunction::Bt1886)
    };

    unsafe { cf_release(value) };
    result
}

unsafe fn copy_attachment(pixel_buffer: CVPixelBufferRef, key: CFStringRef) -> Option<CFTypeRef> {
    let mut mode: CVAttachmentMode = 0;
    let value = unsafe { CVBufferCopyAttachment(pixel_buffer.cast(), key, &mut mode) };
    (!value.is_null()).then_some(value)
}

fn create_decoder(
    format_description: CMVideoFormatDescriptionRef,
    callback_ref_con: *mut c_void,
    depth: u8,
) -> Result<VTDecompressionSessionRef, String> {
    if depth > 8 {
        return create_hardware_decoder_session(
            format_description,
            Some(OutputPixelFormat::P010Full),
            callback_ref_con,
        )
        .or_else(|_| {
            create_hardware_decoder_session(
                format_description,
                Some(OutputPixelFormat::P010),
                callback_ref_con,
            )
        });
    }
    let probe = create_hardware_decoder_session(format_description, None, callback_ref_con)?;
    let performance_order = copy_performance_ordered_pixel_formats(probe);
    unsafe {
        VTDecompressionSessionInvalidate(probe);
        cf_release(probe.cast_const());
    }

    if let Some(formats) = performance_order {
        if let Some(selected) = formats.iter().copied().find_map(hiraku_pixel_format) {
            let session = create_hardware_decoder_session(
                format_description,
                Some(selected),
                callback_ref_con,
            )?;
            return Ok(session);
        }

        let listed = formats
            .into_iter()
            .map(fourcc)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "VideoToolbox hardware video decoder exposes no Hiraku-compatible output format; performance list: [{listed}]"
        ));
    }

    // The performance list is optional. In its absence there is no API-provided speed ordering.
    // Prefer full-range NV12 to avoid reducing coverage precision in packed-alpha
    // videos, then try video-range NV12 and planar I420. Keep the first successful
    // session rather than destroying it and creating a third session.
    let mut errors = Vec::new();
    for candidate in [
        OutputPixelFormat::Nv12Full,
        OutputPixelFormat::Nv12,
        OutputPixelFormat::I420,
    ] {
        match create_hardware_decoder_session(format_description, Some(candidate), callback_ref_con)
        {
            Ok(session) => return Ok(session),
            Err(error) => errors.push(format!("{}: {error}", candidate.name())),
        }
    }

    Err(format!(
        "failed to create VideoToolbox hardware video decoder with NV12 or I420 output: {}",
        errors.join("; ")
    ))
}

fn hiraku_pixel_format(format: OSType) -> Option<OutputPixelFormat> {
    match format {
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_FULL_RANGE => Some(OutputPixelFormat::Nv12Full),
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_VIDEO_RANGE => Some(OutputPixelFormat::Nv12),
        K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_PLANAR => Some(OutputPixelFormat::I420),
        _ => None,
    }
}

#[cfg(test)]
mod output_format_tests {
    use super::*;

    #[test]
    fn full_range_nv12_is_a_supported_hardware_output() {
        for format in [
            OutputPixelFormat::Nv12Full,
            OutputPixelFormat::Nv12,
            OutputPixelFormat::I420,
        ] {
            assert_eq!(hiraku_pixel_format(format.ostype()), Some(format));
        }
        assert_eq!(
            hiraku_pixel_format(u32::from_be_bytes(*b"420f")),
            Some(OutputPixelFormat::Nv12Full)
        );
        assert_eq!(hiraku_pixel_format(0), None);
    }

    #[test]
    fn av1_format_description_preserves_signaled_colors_only() {
        // Two real av1C records: full-range sRGB chapter animation and untagged opening.
        let chapter = b"\x81\x08\x0c\x00\x0a\x0f\x02\x00\x00\x42\xb5\x53\xfe\xcf\x80\x5f\x02\x02\x1a\x03\x08";
        let opening = b"\x81\x05\x0d\x00\x0a\x0c\x02\x00\x00\x2d\x6a\x67\xfd\x9e\x01\x7c\x01\x20";
        let expected = unsafe {
            [
                (
                    kCMFormatDescriptionExtension_ColorPrimaries,
                    CVColorPrimariesGetStringForIntegerCodePoint(1),
                ),
                (
                    kCMFormatDescriptionExtension_TransferFunction,
                    kCVImageBufferTransferFunction_sRGB,
                ),
                (
                    kCMFormatDescriptionExtension_YCbCrMatrix,
                    CVYCbCrMatrixGetStringForIntegerCodePoint(1),
                ),
            ]
        };
        for (record, height, tagged) in [
            (chapter.as_slice(), 1440, true),
            (opening.as_slice(), 720, false),
        ] {
            let fmt = create_format_description(
                1280, height, u32::from_be_bytes(*b"av01"), "av1C", record,
            )
            .unwrap();
            for (key, value) in expected {
                let actual = unsafe { CMFormatDescriptionGetExtension(fmt, key) };
                if tagged {
                    assert!(!actual.is_null() && unsafe { CFEqual(actual, value) } != 0);
                } else {
                    assert!(actual.is_null());
                }
            }
            unsafe { cf_release(fmt.cast_const()) };
        }
    }
}

fn copy_performance_ordered_pixel_formats(
    session: VTDecompressionSessionRef,
) -> Option<Vec<OSType>> {
    let mut value: CFTypeRef = ptr::null();
    let status = unsafe {
        VTSessionCopyProperty(
            session,
            kVTDecompressionPropertyKey_SupportedPixelFormatsOrderedByPerformance,
            kCFAllocatorDefault,
            (&mut value as *mut CFTypeRef).cast(),
        )
    };

    // Apple documents this property as optional. Failure or a null value means no performance list
    // is available, so compatibility probing is required.
    if status != NO_ERR || value.is_null() {
        if !value.is_null() {
            unsafe { cf_release(value) };
        }
        return None;
    }

    let array = value as CFArrayRef;
    let count = unsafe { CFArrayGetCount(array) };
    let mut formats = Vec::with_capacity(count.max(0) as usize);
    for index in 0..count {
        let number = unsafe { CFArrayGetValueAtIndex(array, index) } as CFNumberRef;
        if number.is_null() {
            continue;
        }
        let mut raw: i32 = 0;
        let ok = unsafe {
            CFNumberGetValue(
                number,
                K_CF_NUMBER_SINT32_TYPE,
                (&mut raw as *mut i32).cast(),
            )
        };
        if ok != 0 {
            formats.push(raw as OSType);
        }
    }
    unsafe { cf_release(value) };
    Some(formats)
}

fn create_hardware_decoder_session(
    format_description: CMVideoFormatDescriptionRef,
    output_format: Option<OutputPixelFormat>,
    callback_ref_con: *mut c_void,
) -> Result<VTDecompressionSessionRef, String> {
    let decoder_spec = cf_dictionary(&[(
        unsafe { kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder },
        unsafe { kCFBooleanTrue },
    )])?;

    let mut pixel_format_number: CFNumberRef = ptr::null();
    let mut image_attributes: CFDictionaryRef = ptr::null();

    if let Some(output_format) = output_format {
        let pixel_format = output_format.ostype() as i32;
        pixel_format_number = unsafe {
            CFNumberCreate(
                kCFAllocatorDefault,
                K_CF_NUMBER_SINT32_TYPE,
                (&pixel_format as *const i32).cast(),
            )
        };
        if pixel_format_number.is_null() {
            unsafe { cf_release(decoder_spec) };
            return Err("CFNumberCreate(pixel format) failed".into());
        }
        image_attributes = match cf_dictionary(&[(
            unsafe { kCVPixelBufferPixelFormatTypeKey },
            pixel_format_number,
        )]) {
            Ok(value) => value,
            Err(error) => {
                unsafe {
                    cf_release(pixel_format_number);
                    cf_release(decoder_spec);
                }
                return Err(error);
            }
        };
    }

    let callback = VTDecompressionOutputCallbackRecord {
        decompression_output_callback: Some(output_callback),
        decompression_output_ref_con: callback_ref_con,
    };
    let mut session = ptr::null_mut();
    let status = unsafe {
        VTDecompressionSessionCreate(
            kCFAllocatorDefault,
            format_description,
            decoder_spec,
            image_attributes,
            &callback,
            &mut session,
        )
    };

    unsafe {
        cf_release(image_attributes);
        cf_release(pixel_format_number);
        cf_release(decoder_spec);
    }

    check_status(status, "VTDecompressionSessionCreate")?;
    if session.is_null() {
        return Err("VTDecompressionSessionCreate returned null".into());
    }
    Ok(session)
}

/// The av1C record may contain a sequence header as its first config OBU.
/// A four-byte record without one is legal; leave the driver's defaults alone.
fn av1_color(description: &[u8]) -> Option<scuffle_av1::seq::ColorConfig> {
    use scuffle_av1::{ObuHeader, ObuType, seq::SequenceHeaderObu};

    let [0x81, _, _, _, obu @ ..] = description else {
        return None;
    };
    let mut obu = obu;
    let header = ObuHeader::parse(&mut obu).ok()?;
    if header.obu_type != ObuType::SequenceHeader {
        return None;
    }
    let mut payload = obu.get(..usize::try_from(header.size?).ok()?)?;
    Some(SequenceHeaderObu::parse(header, &mut payload).ok()?.color_config)
}

fn format_extensions(
    atom: &str,
    description: &[u8],
    atoms: CFDictionaryRef,
) -> Result<CFDictionaryRef, String> {
    let atoms_entry = (
        unsafe { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms },
        atoms,
    );
    let color = match atom {
        "av1C" => av1_color(description),
        _ => None,
    };
    let Some(color) = color else {
        return cf_dictionary(&[atoms_entry]);
    };
    // With just the av1C atom, VideoToolbox can return unchanged sRGB samples
    // labeled BT.709. Supply the CICP fields as CoreMedia input extensions;
    // range still comes from the actual negotiated output pixel format.
    let primaries = color.color_primaries.into();
    let transfer = color.transfer_characteristics.into();
    let matrix = color.matrix_coefficients.into();
    unsafe {
        cf_dictionary(&[
            atoms_entry,
            (
                kCMFormatDescriptionExtension_ColorPrimaries,
                CVColorPrimariesGetStringForIntegerCodePoint(primaries),
            ),
            (
                kCMFormatDescriptionExtension_TransferFunction,
                CVTransferFunctionGetStringForIntegerCodePoint(transfer),
            ),
            (
                kCMFormatDescriptionExtension_YCbCrMatrix,
                CVYCbCrMatrixGetStringForIntegerCodePoint(matrix),
            ),
        ])
    }
}

fn create_format_description(
    width: u32,
    height: u32,
    codec_type: OSType,
    atom: &str,
    description: &[u8],
) -> Result<CMVideoFormatDescriptionRef, String> {
    // Validate before creating CF objects so conversion failures cannot leak those objects.
    let width = i32::try_from(width).map_err(|_| "video width exceeds i32".to_string())?;
    let height = i32::try_from(height).map_err(|_| "video height exceeds i32".to_string())?;
    let atom_data = unsafe {
        CFDataCreate(
            kCFAllocatorDefault,
            description.as_ptr(),
            isize::try_from(description.len())
                .map_err(|_| "codec description is too large".to_string())?,
        )
    };
    if atom_data.is_null() {
        return Err("CFDataCreate(codec description) failed".into());
    }

    let atom_key = match cf_string(atom) {
        Ok(value) => value,
        Err(error) => {
            unsafe { cf_release(atom_data) };
            return Err(error);
        }
    };
    let atoms = match cf_dictionary(&[(atom_key, atom_data)]) {
        Ok(value) => value,
        Err(error) => {
            unsafe {
                cf_release(atom_key);
                cf_release(atom_data);
            }
            return Err(error);
        }
    };
    let extensions = match format_extensions(atom, description, atoms) {
        Ok(value) => value,
        Err(error) => {
            unsafe {
                cf_release(atoms);
                cf_release(atom_key);
                cf_release(atom_data);
            }
            return Err(error);
        }
    };

    let mut format_description = ptr::null_mut();
    let status = unsafe {
        CMVideoFormatDescriptionCreate(
            kCFAllocatorDefault,
            codec_type,
            width,
            height,
            extensions,
            &mut format_description,
        )
    };

    unsafe {
        cf_release(extensions);
        cf_release(atoms);
        cf_release(atom_key);
        cf_release(atom_data);
    }

    check_status(status, "CMVideoFormatDescriptionCreate")?;
    if format_description.is_null() {
        return Err("CMVideoFormatDescriptionCreate returned null".into());
    }
    Ok(format_description)
}

fn create_sample_buffer(
    packet: &[u8],
    format_description: CMVideoFormatDescriptionRef,
    pts: CMTime,
    duration: CMTime,
) -> Result<CMSampleBufferRef, String> {
    let mut block_buffer = ptr::null_mut();
    let status = unsafe {
        CMBlockBufferCreateWithMemoryBlock(
            kCFAllocatorDefault,
            ptr::null_mut(),
            packet.len(),
            kCFAllocatorDefault,
            ptr::null(),
            0,
            packet.len(),
            0,
            &mut block_buffer,
        )
    };
    check_status(status, "CMBlockBufferCreateWithMemoryBlock")?;
    if block_buffer.is_null() {
        return Err("CMBlockBufferCreateWithMemoryBlock returned null".into());
    }

    let status = unsafe {
        CMBlockBufferReplaceDataBytes(packet.as_ptr().cast(), block_buffer, 0, packet.len())
    };
    if let Err(error) = check_status(status, "CMBlockBufferReplaceDataBytes") {
        unsafe { cf_release(block_buffer.cast_const()) };
        return Err(error);
    }

    let timing = CMSampleTimingInfo {
        duration,
        presentation_time_stamp: pts,
        decode_time_stamp: CMTime::INVALID,
    };
    let sample_size = packet.len();
    let mut sample_buffer = ptr::null_mut();
    let status = unsafe {
        CMSampleBufferCreateReady(
            kCFAllocatorDefault,
            block_buffer,
            format_description,
            1,
            1,
            &timing,
            1,
            &sample_size,
            &mut sample_buffer,
        )
    };
    unsafe { cf_release(block_buffer.cast_const()) };

    check_status(status, "CMSampleBufferCreateReady")?;
    if sample_buffer.is_null() {
        return Err("CMSampleBufferCreateReady returned null".into());
    }
    Ok(sample_buffer)
}

fn cf_string(value: &str) -> Result<CFStringRef, String> {
    let mut bytes = Vec::with_capacity(value.len() + 1);
    bytes.extend_from_slice(value.as_bytes());
    bytes.push(0);
    let result = unsafe {
        CFStringCreateWithCString(
            kCFAllocatorDefault,
            bytes.as_ptr().cast(),
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    (!result.is_null())
        .then_some(result)
        .ok_or_else(|| format!("CFStringCreateWithCString failed for {value:?}"))
}

/// CoreVideo returns null for unspecified or unsupported CICP code points.
/// Omit those optional entries rather than replacing them with guesses.
fn cf_dictionary<const N: usize>(entries: &[(CFTypeRef, CFTypeRef); N]) -> Result<CFDictionaryRef, String> {
    let mut keys = [ptr::null(); N];
    let mut values = [ptr::null(); N];
    let mut count = 0;
    for &(key, value) in entries {
        if !value.is_null() {
            keys[count] = key;
            values[count] = value;
            count += 1;
        }
    }
    let dictionary = unsafe {
        CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            count as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    };
    (!dictionary.is_null())
        .then_some(dictionary)
        .ok_or_else(|| "CFDictionaryCreate failed".into())
}

unsafe fn cf_release(value: CFTypeRef) {
    if !value.is_null() {
        unsafe { CFRelease(value) };
    }
}

fn timestamp_to_cm_time(timestamp: i64, numer: u32, denom: u32) -> Result<CMTime, String> {
    if denom == 0 {
        return Err("invalid decoder time base denominator".into());
    }
    let value = timestamp
        .checked_mul(i64::from(numer))
        .ok_or_else(|| "timestamp overflow".to_string())?;
    let timescale = i32::try_from(denom)
        .map_err(|_| "time base denominator exceeds CoreMedia CMTime range".to_string())?;
    Ok(CMTime::new(value, timescale))
}

fn cm_time_to_timestamp(time: CMTime) -> Result<i64, String> {
    if time.flags & K_CM_TIME_FLAGS_VALID == 0 || time.timescale <= 0 {
        return Err("VideoToolbox returned an invalid presentation timestamp".into());
    }
    i64::try_from(i128::from(time.value) * 1_000_000 / i128::from(time.timescale))
        .map_err(|_| "VideoToolbox timestamp exceeds i64 microseconds".into())
}

fn checked_plane_len(stride: usize, height: u32, name: &str) -> Result<usize, String> {
    stride
        .checked_mul(usize::try_from(height).map_err(|_| format!("{name} height overflow"))?)
        .filter(|len| *len <= isize::MAX as usize)
        .ok_or_else(|| format!("{name} size overflow"))
}

fn usize_to_u32(value: usize, name: &str) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| format!("{name} exceeds u32"))
}

fn check_status(status: OSStatus, operation: &str) -> Result<(), String> {
    if status == NO_ERR {
        Ok(())
    } else {
        Err(format!("{operation} failed: OSStatus {status}"))
    }
}

fn check_cv_return(status: CVReturn, operation: &str) -> Result<(), String> {
    if status == K_CV_RETURN_SUCCESS {
        Ok(())
    } else {
        Err(format!("{operation} failed: CVReturn {status}"))
    }
}

fn fourcc(value: OSType) -> String {
    let bytes = value.to_be_bytes();
    if bytes.iter().all(|byte| byte.is_ascii_graphic()) {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("0x{value:08x}")
    }
}

type OSStatus = i32;
type CVReturn = i32;
type OSType = u32;
type CFIndex = isize;
type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDataRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFArrayRef = *const c_void;
type CVAttachmentMode = u32;

type CMBlockBufferRef = *mut c_void;
type CMSampleBufferRef = *mut c_void;
type CMVideoFormatDescriptionRef = *mut c_void;
type VTDecompressionSessionRef = *mut c_void;
type CVImageBufferRef = *mut c_void;
type CVPixelBufferRef = *mut c_void;
type CVBufferRef = *mut c_void;

type VTDecodeFrameFlags = u32;
type VTDecodeInfoFlags = u32;

const NO_ERR: OSStatus = 0;
const K_CV_RETURN_SUCCESS: CVReturn = 0;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: i32 = 3;
const K_CM_TIME_FLAGS_VALID: u32 = 1;
const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;

const K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_VIDEO_RANGE: OSType = u32::from_be_bytes(*b"420v");
const K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_BIPLANAR_FULL_RANGE: OSType = u32::from_be_bytes(*b"420f");
const K_CV_PIXEL_FORMAT_TYPE_420YPCBCR8_PLANAR: OSType = u32::from_be_bytes(*b"y420");

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

impl CMTime {
    const INVALID: Self = Self {
        value: 0,
        timescale: 0,
        flags: 0,
        epoch: 0,
    };

    const fn new(value: i64, timescale: i32) -> Self {
        Self {
            value,
            timescale,
            flags: K_CM_TIME_FLAGS_VALID,
            epoch: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CMSampleTimingInfo {
    duration: CMTime,
    presentation_time_stamp: CMTime,
    decode_time_stamp: CMTime,
}

type VTDecompressionOutputCallback = unsafe extern "C" fn(
    decompression_output_ref_con: *mut c_void,
    source_frame_ref_con: *mut c_void,
    status: OSStatus,
    info_flags: VTDecodeInfoFlags,
    image_buffer: CVImageBufferRef,
    presentation_time_stamp: CMTime,
    presentation_duration: CMTime,
);

#[repr(C)]
struct VTDecompressionOutputCallbackRecord {
    decompression_output_callback: Option<VTDecompressionOutputCallback>,
    decompression_output_ref_con: *mut c_void,
}

#[repr(C)]
struct CFDictionaryKeyCallBacks {
    version: CFIndex,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
}

#[repr(C)]
struct CFDictionaryValueCallBacks {
    version: CFIndex,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;

    fn CFRelease(cf: CFTypeRef);
    fn CFEqual(cf1: CFTypeRef, cf2: CFTypeRef) -> u8;
    fn CFStringCreateWithCString(
        allocator: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
    fn CFNumberCreate(
        allocator: CFAllocatorRef,
        the_type: i32,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    fn CFNumberGetValue(number: CFNumberRef, the_type: i32, value_ptr: *mut c_void) -> u8;
    fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(array: CFArrayRef, index: CFIndex) -> *const c_void;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: CFIndex,
        key_callbacks: *const CFDictionaryKeyCallBacks,
        value_callbacks: *const CFDictionaryValueCallBacks,
    ) -> CFDictionaryRef;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    static kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: CFStringRef;
    static kCMFormatDescriptionExtension_ColorPrimaries: CFStringRef;
    static kCMFormatDescriptionExtension_TransferFunction: CFStringRef;
    static kCMFormatDescriptionExtension_YCbCrMatrix: CFStringRef;
    #[cfg(test)]
    fn CMFormatDescriptionGetExtension(description: CMVideoFormatDescriptionRef, key: CFStringRef) -> CFTypeRef;

    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFAllocatorRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        length_size: i32,
        out: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: CFAllocatorRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        length_size: i32,
        extensions: CFDictionaryRef,
        out: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreate(
        allocator: CFAllocatorRef,
        codec_type: OSType,
        width: i32,
        height: i32,
        extensions: CFDictionaryRef,
        format_description_out: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        structure_allocator: CFAllocatorRef,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: CFAllocatorRef,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut CMBlockBufferRef,
    ) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(
        source_bytes: *const c_void,
        destination_buffer: CMBlockBufferRef,
        offset_into_destination: usize,
        data_length: usize,
    ) -> OSStatus;
    fn CMSampleBufferCreateReady(
        allocator: CFAllocatorRef,
        data_buffer: CMBlockBufferRef,
        format_description: CMVideoFormatDescriptionRef,
        num_samples: isize,
        num_sample_timing_entries: isize,
        sample_timing_array: *const CMSampleTimingInfo,
        num_sample_size_entries: isize,
        sample_size_array: *const usize,
        sample_buffer_out: *mut CMSampleBufferRef,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    fn CVColorPrimariesGetStringForIntegerCodePoint(code: i32) -> CFStringRef;
    fn CVTransferFunctionGetStringForIntegerCodePoint(code: i32) -> CFStringRef;
    fn CVYCbCrMatrixGetStringForIntegerCodePoint(code: i32) -> CFStringRef;

    static kCVImageBufferYCbCrMatrixKey: CFStringRef;
    static kCVImageBufferColorPrimariesKey: CFStringRef;
    static kCVImageBufferColorPrimaries_ITU_R_2020: CFStringRef;
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: CFStringRef;
    static kCVImageBufferYCbCrMatrix_ITU_R_2020: CFStringRef;
    static kCVImageBufferYCbCrMatrix_SMPTE_240M_1995: CFStringRef;

    static kCVImageBufferTransferFunctionKey: CFStringRef;
    static kCVImageBufferTransferFunction_sRGB: CFStringRef;
    static kCVImageBufferTransferFunction_SMPTE_ST_428_1: CFStringRef;
    static kCVImageBufferTransferFunction_ITU_R_2100_HLG: CFStringRef;
    static kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ: CFStringRef;

    fn CVBufferCopyAttachment(
        buffer: CVBufferRef,
        key: CFStringRef,
        attachment_mode: *mut CVAttachmentMode,
    ) -> CFTypeRef;
    fn CVPixelBufferGetPixelFormatType(pixel_buffer: CVPixelBufferRef) -> OSType;
    fn CVPixelBufferGetWidth(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetPlaneCount(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferGetWidthOfPlane(pixel_buffer: CVPixelBufferRef, plane_index: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(pixel_buffer: CVPixelBufferRef, plane_index: usize) -> usize;
    fn CVPixelBufferGetBytesPerRowOfPlane(
        pixel_buffer: CVPixelBufferRef,
        plane_index: usize,
    ) -> usize;
    fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> CVReturn;
    fn CVPixelBufferUnlockBaseAddress(
        pixel_buffer: CVPixelBufferRef,
        unlock_flags: u64,
    ) -> CVReturn;
    fn CVPixelBufferGetBaseAddressOfPlane(
        pixel_buffer: CVPixelBufferRef,
        plane_index: usize,
    ) -> *mut c_void;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    static kVTDecompressionPropertyKey_SupportedPixelFormatsOrderedByPerformance: CFStringRef;

    fn VTSessionCopyProperty(
        session: VTDecompressionSessionRef,
        property_key: CFStringRef,
        allocator: CFAllocatorRef,
        property_value_out: *mut c_void,
    ) -> OSStatus;
    fn VTDecompressionSessionCreate(
        allocator: CFAllocatorRef,
        video_format_description: CMVideoFormatDescriptionRef,
        video_decoder_specification: CFDictionaryRef,
        destination_image_buffer_attributes: CFDictionaryRef,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        decompression_session_out: *mut VTDecompressionSessionRef,
    ) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample_buffer: CMSampleBufferRef,
        decode_flags: VTDecodeFrameFlags,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut VTDecodeInfoFlags,
    ) -> OSStatus;
    fn VTDecompressionSessionFinishDelayedFrames(session: VTDecompressionSessionRef) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(
        session: VTDecompressionSessionRef,
    ) -> OSStatus;
    fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
}
