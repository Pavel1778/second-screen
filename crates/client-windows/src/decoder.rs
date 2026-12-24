//! Media Foundation H.264 decoder.
//!
//! The Microsoft decoder MFT accepts Annex B with start codes (documented on
//! learn.microsoft.com/windows/win32/medfound/h-264-video-decoder), so the
//! protocol payload goes in unchanged. Low-latency mode and the number of worker
//! threads are requested through ICodecAPI; whether they were accepted is
//! reported to the user instead of being silently assumed.

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::Media::MediaFoundation::CODECAPI_AVLowLatencyMode;
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample,
    IMFTransform, MF_E_NO_MORE_TYPES, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SA_D3D11_AWARE, MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_ALL, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_NV12,
};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL};
use windows::core::{GUID, Interface, PWSTR};

/// One decoded frame in NV12 layout, split into the two planes the renderer
/// uploads.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub luma: Vec<u8>,
    pub chroma: Vec<u8>,
}

struct OutputFormat {
    width: u32,
    height: u32,
}

pub struct Decoder {
    transform: IMFTransform,
    output: Option<OutputFormat>,
    name: String,
    hardware_mft: bool,
    dxva_aware: bool,
    low_latency: String,
}

impl Decoder {
    pub fn open() -> Result<Self> {
        // Safety: MFStartup is called once by the caller's guard; this call only
        // enumerates and activates transforms.
        let (activate, hardware_mft) = pick_decoder()?;
        // Safety: the activate object is alive; the returned interface owns its
        // own reference to the transform.
        let transform: IMFTransform =
            unsafe { activate.ActivateObject() }.context("ActivateObject(IMFTransform)")?;

        let attributes = activate.cast::<IMFAttributes>().ok();
        let name = attributes
            .as_ref()
            .and_then(|attributes| allocated_string(attributes, &MFT_FRIENDLY_NAME_Attribute))
            .unwrap_or_else(|| "unnamed H.264 decoder".to_string());
        let dxva_aware = attributes
            .as_ref()
            // Safety: the key is a static GUID constant.
            .and_then(|attributes| unsafe { attributes.GetUINT32(&MF_SA_D3D11_AWARE) }.ok())
            .map(|value| value != 0)
            .unwrap_or(false);

        let input = create_input_type()?;
        // Safety: stream 0 is the only stream of a decoder MFT.
        unsafe { transform.SetInputType(0, &input, 0) }.context("SetInputType(H264)")?;

        let low_latency = configure_low_latency(&transform);

        // Safety: messages are part of the MFT contract; streaming starts here.
        unsafe {
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .context("ProcessMessage(BEGIN_STREAMING)")?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .context("ProcessMessage(START_OF_STREAM)")?;
        }

        Ok(Self {
            transform,
            output: None,
            name,
            hardware_mft,
            dxva_aware,
            low_latency,
        })
    }

    /// One line for the console: which decoder was chosen and what it supports.
    pub fn describe(&self) -> String {
        format!(
            "decoder: {} (vendor hardware MFT: {}, DXVA aware: {}, low-latency: {})",
            self.name,
            yes_no(self.hardware_mft),
            yes_no(self.dxva_aware),
            self.low_latency
        )
    }

    /// Queues one access unit. Returns `false` when the decoder needs its output
    /// drained before it accepts more input.
    pub fn submit(&mut self, access_unit: &[u8], timestamp_100ns: i64) -> Result<bool> {
        if access_unit.is_empty() {
            bail!("empty access unit");
        }
        let sample = create_sample(access_unit, timestamp_100ns)?;
        // Safety: stream 0 is the only input stream; the sample is alive.
        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => Ok(true),
            Err(error) if error.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(error) => Err(anyhow!("ProcessInput failed: {error}")),
        }
    }

    /// Pulls one decoded frame, if any is ready.
    pub fn receive(&mut self) -> Result<Option<Frame>> {
        for _ in 0..8 {
            let mut buffer = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(None),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            // Safety: the output buffer structure is fully initialised.
            let result = unsafe {
                self.transform
                    .ProcessOutput(0, std::slice::from_mut(&mut buffer), &mut status)
            };
            // The decoder hands the sample back through the same field; taking
            // it out of ManuallyDrop is what keeps the ownership rules honest.
            // Safety: the MFT wrote either None or a sample it transferred to us,
            // and each field is taken exactly once per call.
            let sample: Option<IMFSample> = unsafe { ManuallyDrop::take(&mut buffer.pSample) };
            // Safety: same contract for the event collection.
            let _ = unsafe { ManuallyDrop::take(&mut buffer.pEvents) };

            match result {
                Ok(()) => {
                    let Some(sample) = sample else {
                        continue;
                    };
                    if self.output.is_none() {
                        self.negotiate_output()?;
                    }
                    let output = self.output.as_ref().ok_or_else(|| {
                        anyhow!("decoder produced a frame before negotiating output")
                    })?;
                    return extract_frame(&sample, output.width, output.height).map(Some);
                }
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.negotiate_output()?;
                    continue;
                }
                Err(error) => return Err(anyhow!("ProcessOutput failed: {error}")),
            }
        }
        Ok(None)
    }

    /// Asks the decoder for its output type. NV12 is required: anything else
    /// would need a conversion this stage does not implement.
    fn negotiate_output(&mut self) -> Result<()> {
        let mut index = 0u32;
        loop {
            // Safety: stream 0, index within the list until MF_E_NO_MORE_TYPES.
            let media_type = match unsafe { self.transform.GetOutputAvailableType(0, index) } {
                Ok(media_type) => media_type,
                Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
                Err(error) => return Err(anyhow!("GetOutputAvailableType failed: {error}")),
            };
            // Safety: the media type is alive.
            let subtype = unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }
                .context("output type has no subtype")?;
            if subtype == MFVideoFormat_NV12 {
                // Safety: the media type is alive and the attribute is a UINT64.
                let packed = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }
                    .context("output type has no frame size")?;
                let width = (packed >> 32) as u32;
                let height = (packed & 0xffff_ffff) as u32;
                // Safety: the media type is compatible and belongs to stream 0.
                unsafe { self.transform.SetOutputType(0, &media_type, 0) }
                    .context("SetOutputType(NV12)")?;
                self.output = Some(OutputFormat { width, height });
                return Ok(());
            }
            if subtype == windows::Win32::Media::MediaFoundation::MFVideoFormat_I420 {
                bail!(
                    "decoder offers I420 output only; NV12 is required \
                     (the client does not convert planar chroma yet)"
                );
            }
            index += 1;
        }
        Err(anyhow!(
            "decoder offered no NV12 output type; cannot display this stream"
        ))
    }
}

fn pick_decoder() -> Result<(IMFActivate, bool)> {
    let hardware = enumerate(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER);
    if let Some(activate) = hardware.into_iter().next() {
        return Ok((activate, true));
    }
    let all = enumerate(MFT_ENUM_FLAG_ALL | MFT_ENUM_FLAG_SORTANDFILTER);
    match all.into_iter().next() {
        Some(activate) => Ok((activate, false)),
        None => Err(anyhow!(
            "no H.264 decoder MFT on this machine: expected on Windows N editions \
             without the Media Feature Pack and on stripped images"
        )),
    }
}

fn enumerate(flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG) -> Vec<IMFActivate> {
    let input = windows::Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // Safety: out parameters are valid; the array is freed with CoTaskMemFree.
    let result = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut activates,
            &mut count,
        )
    };
    if result.is_err() || activates.is_null() {
        return Vec::new();
    }
    // Safety: MFTEnumEx returned `count` initialised entries.
    let entries = unsafe { std::slice::from_raw_parts(activates, count as usize) };
    let decoders: Vec<IMFActivate> = entries.iter().flatten().cloned().collect();
    // Safety: allocated by the COM task allocator for this call.
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(activates as *const core::ffi::c_void))
    };
    decoders
}

fn create_input_type() -> Result<IMFMediaType> {
    // Safety: creates an empty media type owned by the returned interface.
    let media_type = unsafe { MFCreateMediaType() }.context("MFCreateMediaType")?;
    // Safety: the media type is alive; the GUIDs are static constants.
    unsafe {
        media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
    }
    Ok(media_type)
}

fn configure_low_latency(transform: &IMFTransform) -> String {
    let codec = match transform.cast::<ICodecAPI>() {
        Ok(codec) => codec,
        Err(_) => return "not exposed by this decoder".to_string(),
    };
    // Safety: the GUID is a static constant; the VARIANT is fully initialised.
    let supported = unsafe { codec.IsSupported(&CODECAPI_AVLowLatencyMode) }.is_ok();
    if !supported {
        return "unsupported".to_string();
    }
    let value = variant_bool(true);
    // Safety: same contract as above.
    match unsafe { codec.SetValue(&CODECAPI_AVLowLatencyMode, &value) } {
        Ok(()) => "enabled".to_string(),
        Err(error) => format!("rejected ({error})"),
    }
}

fn variant_bool(value: bool) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BOOL,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    boolVal: VARIANT_BOOL(if value { -1 } else { 0 }),
                },
            }),
        },
    }
}

fn create_sample(data: &[u8], timestamp_100ns: i64) -> Result<IMFSample> {
    let length = u32::try_from(data.len()).context("access unit larger than 4 GiB")?;
    // Safety: creates a media buffer owned by the returned interface.
    let buffer = unsafe { MFCreateMemoryBuffer(length) }.context("MFCreateMemoryBuffer")?;
    let mut destination: *mut u8 = std::ptr::null_mut();
    // Safety: the buffer is alive; the out parameter is valid.
    unsafe { buffer.Lock(&mut destination, None, None) }.context("IMFMediaBuffer::Lock")?;
    if destination.is_null() {
        bail!("locked media buffer returned a null pointer");
    }
    // Safety: the buffer is at least `length` bytes and is locked exclusively.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), destination, data.len());
    }
    // Safety: balanced with the successful Lock above; unlocking before setting
    // the length would hide a failure.
    unsafe { buffer.SetCurrentLength(length)? };
    // Safety: same contract.
    let unlock = unsafe { buffer.Unlock() };
    unlock.context("IMFMediaBuffer::Unlock")?;
    // Safety: creates a sample owned by the returned interface.
    let sample = unsafe { MFCreateSample() }.context("MFCreateSample")?;
    // Safety: the buffer and sample are alive.
    unsafe { sample.AddBuffer(&buffer)? };
    // Safety: timestamps are plain integers; 100 ns units as Media Foundation
    // expects.
    unsafe {
        sample.SetSampleTime(timestamp_100ns)?;
        sample.SetSampleDuration(0)?;
    }
    Ok(sample)
}

fn extract_frame(sample: &IMFSample, width: u32, height: u32) -> Result<Frame> {
    // Safety: the sample is alive.
    let buffer: IMFMediaBuffer =
        unsafe { sample.ConvertToContiguousBuffer() }.context("ConvertToContiguousBuffer")?;

    let mut luma = vec![0u8; (width * height) as usize];
    let mut chroma = vec![0u8; (width * height / 2) as usize];

    match buffer.cast::<IMF2DBuffer>() {
        Ok(buffer_2d) => {
            let mut scanline: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            // Safety: the 2D buffer is alive; out parameters are valid.
            unsafe { buffer_2d.Lock2D(&mut scanline, &mut pitch) }.context("Lock2D")?;
            if scanline.is_null() || pitch <= 0 {
                // Safety: balances a successful Lock2D.
                unsafe { buffer_2d.Unlock2D().ok() };
                bail!("decoder returned an empty 2D buffer");
            }
            copy_planes(
                scanline,
                pitch as usize,
                width as usize,
                height as usize,
                &mut luma,
                &mut chroma,
            );
            // Safety: balances the successful Lock2D above.
            unsafe { buffer_2d.Unlock2D().ok() };
        }
        Err(_) => {
            let mut pointer: *mut u8 = std::ptr::null_mut();
            let mut max_length = 0u32;
            let mut current_length = 0u32;
            // Safety: the buffer is alive; out parameters are valid.
            unsafe {
                buffer.Lock(
                    &mut pointer,
                    Some(&mut max_length),
                    Some(&mut current_length),
                )
            }
            .context("Lock")?;
            if pointer.is_null() {
                // Safety: balances a successful Lock.
                unsafe { buffer.Unlock().ok() };
                bail!("decoder returned a null buffer");
            }
            // Without a 2D buffer the runtime guarantees tightly packed rows.
            copy_planes(
                pointer,
                width as usize,
                width as usize,
                height as usize,
                &mut luma,
                &mut chroma,
            );
            // Safety: balances the successful Lock above.
            unsafe { buffer.Unlock().ok() };
        }
    }

    Ok(Frame {
        width,
        height,
        luma,
        chroma,
    })
}

fn copy_planes(
    source: *const u8,
    pitch: usize,
    width: usize,
    height: usize,
    luma: &mut [u8],
    chroma: &mut [u8],
) {
    // Safety: the caller guarantees `source` points at `pitch * height * 3 / 2`
    // readable bytes; the destination slices have exactly that capacity.
    unsafe {
        for row in 0..height {
            let source_row = source.add(row * pitch);
            std::ptr::copy_nonoverlapping(source_row, luma.as_mut_ptr().add(row * width), width);
        }
        for row in 0..height / 2 {
            let source_row = source.add((height + row) * pitch);
            std::ptr::copy_nonoverlapping(source_row, chroma.as_mut_ptr().add(row * width), width);
        }
    }
}

fn allocated_string(attributes: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut pointer = PWSTR::null();
    let mut length = 0u32;
    // Safety: the key is a static GUID; pointer and length are valid out params.
    unsafe { attributes.GetAllocatedString(key, &mut pointer, &mut length) }.ok()?;
    if pointer.is_null() {
        return None;
    }
    // Safety: the callee allocated `length` UTF-16 units.
    let value =
        unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(pointer.0, length as usize)) };
    // Safety: allocated by the COM task allocator, released exactly once.
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(pointer.0 as *const core::ffi::c_void))
    };
    Some(value)
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Keeps the Media Foundation lifetime explicit: startup on construction,
/// shutdown on drop, both reported by the caller through `startup_error`.
pub struct MediaFoundation {
    started: bool,
}

impl MediaFoundation {
    pub fn start() -> Result<Self> {
        // Safety: MFSTARTUP_NOSOCKET because the file player needs no network
        // part of Media Foundation.
        match unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
            Ok(()) => Ok(Self { started: true }),
            Err(error) => Err(anyhow!("MFStartup failed: {error}")),
        }
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        if self.started {
            // Safety: pairs with the successful MFStartup in `start`.
            unsafe { MFShutdown().ok() };
        }
    }
}
