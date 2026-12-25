//! The system's own H.264 or H.265 decoder, used only to look for movement. Gives small grey pictures.
use std::path::Path;

#[cfg(windows)]
mod system {
    use super::*;
    use windows::core::{Interface, HSTRING};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::*;

    pub fn free_space(folder: &Path) -> u64 {
        let mut free = 0;
        let ok = unsafe {
            windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                &HSTRING::from(folder),
                Some(&mut free),
                None,
                None,
            )
        };
        if ok.is_ok() {
            free
        } else {
            u64::MAX
        }
    }

    pub struct Decoder {
        mft: IMFTransform,
        width: usize,
        height: usize,
        stride: usize,
    }
    impl Decoder {
        pub fn new(width: u32, height: u32, hevc: bool) -> Result<Decoder, String> {
            unsafe { Self::open(width, height, hevc) }.map_err(|e| if hevc { "this camera's H.265 video needs \"HEVC Video Extensions\" from the Microsoft Store".into() }
                else { format!("Windows' video decoder is unavailable ({})", e.message()) })
        }
        /// H.265 comes from the Microsoft Store and has to be looked up.
        unsafe fn hevc() -> windows::core::Result<IMFTransform> {
            let kind = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_HEVC,
            };
            let (mut found, mut count) = (std::ptr::null_mut(), 0);
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&kind),
                None,
                &mut found,
                &mut count,
            )?;
            let mut all: Vec<Option<IMFActivate>> = (0..count as usize)
                .map(|i| std::ptr::read(found.add(i)))
                .collect();
            CoTaskMemFree(Some(found as *const _));
            all.iter_mut()
                .filter_map(Option::take)
                .find_map(|a| a.ActivateObject().ok())
                .ok_or_else(|| MF_E_TOPO_CODEC_NOT_FOUND.into())
        }
        unsafe fn open(width: u32, height: u32, hevc: bool) -> windows::core::Result<Decoder> {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let mft: IMFTransform = if hevc {
                Self::hevc()?
            } else {
                CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?
            };
            if let Ok(a) = mft.GetAttributes() {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(
                &MF_MT_SUBTYPE,
                if hevc {
                    &MFVideoFormat_HEVC
                } else {
                    &MFVideoFormat_H264
                },
            )?;
            kind.SetUINT64(&MF_MT_FRAME_SIZE, (width as u64) << 32 | height as u64)?;
            mft.SetInputType(0, &kind, 0)?;
            let mut d = Decoder {
                mft,
                width: width as usize,
                height: height as usize,
                stride: 0,
            };
            d.output()?;
            d.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(d)
        }
        unsafe fn output(&mut self) -> windows::core::Result<()> {
            for i in 0.. {
                let kind = self.mft.GetOutputAvailableType(0, i)?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
                (self.width, self.height) = ((size >> 32) as usize, size as u32 as usize);
                self.stride = kind
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|s| s as i32 as usize)
                    .unwrap_or(self.width);
                return self.mft.SetOutputType(0, &kind, 0);
            }
            unreachable!()
        }
        pub fn decode(
            &mut self,
            data: &[u8],
            time: u64,
            wanted: bool,
        ) -> Result<Option<Vec<u8>>, String> {
            unsafe { self.step(data, time, wanted) }
                .map_err(|e| format!("decoder stopped ({})", e.message()))
        }
        unsafe fn step(
            &mut self,
            data: &[u8],
            time: u64,
            wanted: bool,
        ) -> windows::core::Result<Option<Vec<u8>>> {
            let sample = MFCreateSample()?;
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut at = std::ptr::null_mut();
            buffer.Lock(&mut at, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), at, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime((time * 1000 / 9) as i64)?;
            self.mft.ProcessInput(0, &sample, 0)?;
            let mut view = None;
            loop {
                let info = self.mft.GetOutputStreamInfo(0)?;
                let target = MFCreateSample()?;
                target.AddBuffer(&MFCreateMemoryBuffer(
                    info.cbSize.max((self.stride * self.height * 3 / 2) as u32),
                )?)?;
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: std::mem::ManuallyDrop::new(Some(target)),
                    ..Default::default()
                }];
                let mut status = 0;
                let result = self.mft.ProcessOutput(0, &mut out, &mut status);
                let done = std::mem::ManuallyDrop::take(&mut out[0].pSample);
                drop(std::mem::ManuallyDrop::take(&mut out[0].pEvents));
                match result {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(view),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.output()?;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
                let Some(done) = done.filter(|_| wanted) else {
                    continue;
                };
                let buffer = done.ConvertToContiguousBuffer()?;
                let (mut at, mut size) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut at, None, Some(&mut size))?;
                view = Some(crate::motion::shrink(
                    std::slice::from_raw_parts(at, size as usize),
                    self.width,
                    self.height,
                    self.stride,
                ));
                buffer.Unlock()?;
            }
        }
    }
    impl Drop for Decoder {
        fn drop(&mut self) {
            let _ = self.mft.cast::<windows::core::IUnknown>();
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
}

#[cfg(unix)]
pub fn free_space(folder: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return u64::MAX;
    };
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut s) == 0 {
            s.f_bavail as u64 * s.f_frsize as u64
        } else {
            u64::MAX
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    type Ref = *const c_void;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Time {
        value: i64,
        scale: i32,
        flags: u32,
        epoch: i64,
    }
    #[repr(C)]
    struct Output {
        call: extern "C" fn(*mut c_void, *mut c_void, i32, u32, Ref, Time, Time),
        context: *mut c_void,
    }
    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTDecompressionSessionCreate(
            memory: Ref,
            format: Ref,
            decoder: Ref,
            pixels: Ref,
            output: *const Output,
            out: *mut Ref,
        ) -> i32;
        fn VTDecompressionSessionDecodeFrame(
            session: Ref,
            sample: Ref,
            flags: u32,
            frame: *mut c_void,
            info: *mut u32,
        ) -> i32;
        fn VTDecompressionSessionWaitForAsynchronousFrames(session: Ref) -> i32;
        fn VTDecompressionSessionInvalidate(session: Ref);
    }
    #[link(name = "CoreMedia", kind = "framework")]
    extern "C" {
        fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
            memory: Ref,
            count: usize,
            sets: *const *const u8,
            sizes: *const usize,
            length: i32,
            out: *mut Ref,
        ) -> i32;
        fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
            memory: Ref,
            count: usize,
            sets: *const *const u8,
            sizes: *const usize,
            length: i32,
            extra: Ref,
            out: *mut Ref,
        ) -> i32;
        fn CMBlockBufferCreateWithMemoryBlock(
            memory: Ref,
            data: *mut c_void,
            size: usize,
            owner: Ref,
            source: Ref,
            offset: usize,
            length: usize,
            flags: u32,
            out: *mut Ref,
        ) -> i32;
        fn CMSampleBufferCreateReady(
            memory: Ref,
            data: Ref,
            format: Ref,
            samples: isize,
            times: isize,
            time: Ref,
            sizes: isize,
            size: *const usize,
            out: *mut Ref,
        ) -> i32;
    }
    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        static kCVPixelBufferPixelFormatTypeKey: Ref;
        fn CVPixelBufferLockBaseAddress(picture: Ref, flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(picture: Ref, flags: u64) -> i32;
        fn CVPixelBufferGetBaseAddressOfPlane(picture: Ref, plane: usize) -> *const u8;
        fn CVPixelBufferGetBytesPerRowOfPlane(picture: Ref, plane: usize) -> usize;
        fn CVPixelBufferGetWidthOfPlane(picture: Ref, plane: usize) -> usize;
        fn CVPixelBufferGetHeightOfPlane(picture: Ref, plane: usize) -> usize;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorNull: Ref;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFNumberCreate(memory: Ref, kind: isize, value: *const c_void) -> Ref;
        fn CFDictionaryCreate(
            memory: Ref,
            keys: *const Ref,
            values: *const Ref,
            count: isize,
            key: Ref,
            value: Ref,
        ) -> Ref;
        fn CFRelease(what: Ref);
    }
    const NV12: i32 = i32::from_be_bytes(*b"420v");
    const HIDE: u32 = 1 << 1; // decode without giving the picture
    const DAMAGED: i32 = -12909;

    /// Frees one of the system's objects when it is no longer needed.
    struct Held(Ref);
    impl Drop for Held {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) }
            }
        }
    }

    extern "C" fn picture(
        _: *mut c_void,
        view: *mut c_void,
        status: i32,
        _: u32,
        picture: Ref,
        _: Time,
        _: Time,
    ) {
        if status != 0 || picture.is_null() || view.is_null() {
            return;
        }
        unsafe {
            if CVPixelBufferLockBaseAddress(picture, 1) != 0 {
                return;
            }
            let (at, stride) = (
                CVPixelBufferGetBaseAddressOfPlane(picture, 0),
                CVPixelBufferGetBytesPerRowOfPlane(picture, 0),
            );
            let (width, height) = (
                CVPixelBufferGetWidthOfPlane(picture, 0),
                CVPixelBufferGetHeightOfPlane(picture, 0),
            );
            if !at.is_null() {
                *(view as *mut Option<Vec<u8>>) = Some(crate::motion::shrink(
                    std::slice::from_raw_parts(at, stride * height),
                    width,
                    height,
                    stride,
                ))
            }
            CVPixelBufferUnlockBaseAddress(picture, 1);
        }
    }
    /// The units between the start codes that `motion::annexb` puts there.
    fn units(data: &[u8]) -> Vec<&[u8]> {
        const CODE: [u8; 4] = [0, 0, 0, 1];
        let starts: Vec<usize> = data
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == CODE)
            .map(|(i, _)| i)
            .collect();
        starts
            .iter()
            .enumerate()
            .map(|(i, s)| &data[s + 4..starts.get(i + 1).copied().unwrap_or(data.len())])
            .filter(|u| !u.is_empty())
            .collect()
    }

    pub struct Decoder {
        hevc: bool,
        sets: Vec<Vec<u8>>,
        format: Held,
        session: Held,
    }
    impl Decoder {
        /// The Mac takes the size from the video itself.
        pub fn new(_: u32, _: u32, hevc: bool) -> Result<Decoder, String> {
            Ok(Decoder {
                hevc,
                sets: vec![],
                format: Held(null()),
                session: Held(null()),
            })
        }
        fn is_set(&self, unit: &[u8]) -> bool {
            if self.hevc {
                matches!(unit[0] >> 1 & 63, 32..=34)
            } else {
                matches!(unit[0] & 31, 7 | 8)
            }
        }
        fn stop(&mut self) {
            if !self.session.0.is_null() {
                unsafe { VTDecompressionSessionInvalidate(self.session.0) }
            }
            self.session = Held(null());
        }
        unsafe fn open(&mut self) -> Result<(), String> {
            self.stop();
            let (at, sizes): (Vec<_>, Vec<_>) =
                self.sets.iter().map(|s| (s.as_ptr(), s.len())).unzip();
            let mut format = null();
            let status = if self.hevc {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    null(),
                    at.len(),
                    at.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    null(),
                    &mut format,
                )
            } else {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    null(),
                    at.len(),
                    at.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut format,
                )
            };
            if status != 0 {
                return Err(format!(
                    "the Mac's video decoder does not know this video ({status})"
                ));
            }
            self.format = Held(format);
            let kind = Held(CFNumberCreate(null(), 3, (&NV12 as *const i32).cast()));
            let pixels = Held(CFDictionaryCreate(
                null(),
                &kCVPixelBufferPixelFormatTypeKey,
                &kind.0,
                1,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ));
            let mut session = null();
            let status = VTDecompressionSessionCreate(
                null(),
                format,
                null(),
                pixels.0,
                &Output {
                    call: picture,
                    context: null_mut(),
                },
                &mut session,
            );
            if status != 0 {
                return Err(format!("the Mac's video decoder is unavailable ({status})"));
            }
            self.session = Held(session);
            Ok(())
        }
        pub fn decode(
            &mut self,
            data: &[u8],
            _: u64,
            wanted: bool,
        ) -> Result<Option<Vec<u8>>, String> {
            let (sets, pictures): (Vec<&[u8]>, Vec<&[u8]>) =
                units(data).into_iter().partition(|u| self.is_set(u));
            if !sets.is_empty() && self.sets != sets {
                self.sets = sets.iter().map(|s| s.to_vec()).collect();
                unsafe { self.open()? }
            }
            // Nothing can be shown before the first whole picture.
            if self.session.0.is_null() || pictures.is_empty() {
                return Ok(None);
            }
            let mut all = Vec::with_capacity(data.len());
            for p in pictures {
                all.extend((p.len() as u32).to_be_bytes());
                all.extend(p)
            }
            let mut view: Option<Vec<u8>> = None;
            unsafe {
                let (mut block, mut sample, size) = (null(), null(), all.len());
                let made = CMBlockBufferCreateWithMemoryBlock(
                    null(),
                    all.as_mut_ptr().cast(),
                    size,
                    kCFAllocatorNull,
                    null(),
                    0,
                    size,
                    0,
                    &mut block,
                );
                let block = Held(block);
                if made != 0 {
                    return Err(format!("decoder stopped ({made})"));
                }
                let made = CMSampleBufferCreateReady(
                    null(),
                    block.0,
                    self.format.0,
                    1,
                    0,
                    null(),
                    1,
                    &size,
                    &mut sample,
                );
                let sample = Held(sample);
                if made != 0 {
                    return Err(format!("decoder stopped ({made})"));
                }
                // Returns once the picture is done, so `all` and `view` outlive their use.
                let status = VTDecompressionSessionDecodeFrame(
                    self.session.0,
                    sample.0,
                    if wanted { 0 } else { HIDE },
                    (&raw mut view).cast(),
                    null_mut(),
                );
                VTDecompressionSessionWaitForAsynchronousFrames(self.session.0);
                // One damaged picture is no reason to stop: the next whole one repairs it.
                if status != 0 && status != DAMAGED {
                    return Err(format!("decoder stopped ({status})"));
                }
            }
            Ok(view)
        }
    }
    impl Drop for Decoder {
        fn drop(&mut self) {
            self.stop()
        }
    }
}

#[cfg(target_os = "android")]
mod system {
    use std::ffi::{c_char, c_void};
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        offset: i32,
        size: i32,
        time: i64,
        flags: u32,
    }
    #[link(name = "mediandk")]
    extern "C" {
        fn AMediaCodec_createDecoderByType(mime: *const c_char) -> *mut c_void;
        fn AMediaCodec_configure(
            c: *mut c_void,
            format: *mut c_void,
            surface: *mut c_void,
            crypto: *mut c_void,
            flags: u32,
        ) -> i32;
        fn AMediaCodec_start(c: *mut c_void) -> i32;
        fn AMediaCodec_stop(c: *mut c_void) -> i32;
        fn AMediaCodec_delete(c: *mut c_void) -> i32;
        fn AMediaCodec_dequeueInputBuffer(c: *mut c_void, wait: i64) -> isize;
        fn AMediaCodec_getInputBuffer(c: *mut c_void, i: usize, size: *mut usize) -> *mut u8;
        fn AMediaCodec_queueInputBuffer(
            c: *mut c_void,
            i: usize,
            offset: i64,
            size: usize,
            time: u64,
            flags: u32,
        ) -> i32;
        fn AMediaCodec_dequeueOutputBuffer(c: *mut c_void, info: *mut Info, wait: i64) -> isize;
        fn AMediaCodec_getOutputBuffer(c: *mut c_void, i: usize, size: *mut usize) -> *mut u8;
        fn AMediaCodec_getOutputFormat(c: *mut c_void) -> *mut c_void;
        fn AMediaCodec_releaseOutputBuffer(c: *mut c_void, i: usize, render: bool) -> i32;
        fn AMediaFormat_new() -> *mut c_void;
        fn AMediaFormat_delete(f: *mut c_void) -> i32;
        fn AMediaFormat_setString(f: *mut c_void, key: *const c_char, value: *const c_char);
        fn AMediaFormat_setInt32(f: *mut c_void, key: *const c_char, value: i32);
        fn AMediaFormat_getInt32(f: *mut c_void, key: *const c_char, value: *mut i32) -> bool;
    }
    pub struct Decoder {
        codec: *mut c_void,
        width: usize,
        height: usize,
        stride: usize,
    }
    impl Decoder {
        pub fn new(width: u32, height: u32, hevc: bool) -> Result<Decoder, String> {
            let kind = if hevc { c"video/hevc" } else { c"video/avc" };
            unsafe {
                let codec = AMediaCodec_createDecoderByType(kind.as_ptr());
                if codec.is_null() {
                    return Err("this phone's video decoder is unavailable".into());
                }
                let d = Decoder {
                    codec,
                    width: width as usize,
                    height: height as usize,
                    stride: width as usize,
                };
                let f = AMediaFormat_new();
                AMediaFormat_setString(f, c"mime".as_ptr(), kind.as_ptr());
                for (k, v) in [
                    (c"width", width as i32),
                    (c"height", height as i32),
                    (c"color-format", 0x7F42_0888),
                ] {
                    AMediaFormat_setInt32(f, k.as_ptr(), v)
                }
                let ok =
                    AMediaCodec_configure(codec, f, std::ptr::null_mut(), std::ptr::null_mut(), 0)
                        == 0
                        && AMediaCodec_start(codec) == 0;
                AMediaFormat_delete(f);
                if ok {
                    Ok(d)
                } else {
                    Err("this phone's video decoder could not start".into())
                }
            }
        }
        pub fn decode(
            &mut self,
            data: &[u8],
            time: u64,
            wanted: bool,
        ) -> Result<Option<Vec<u8>>, String> {
            unsafe {
                let i = AMediaCodec_dequeueInputBuffer(self.codec, 200_000);
                if i >= 0 {
                    let mut size = 0;
                    let at = AMediaCodec_getInputBuffer(self.codec, i as usize, &mut size);
                    let n = if at.is_null() || data.len() > size {
                        0
                    } else {
                        data.len()
                    };
                    if n > 0 {
                        std::ptr::copy_nonoverlapping(data.as_ptr(), at, n)
                    }
                    AMediaCodec_queueInputBuffer(self.codec, i as usize, 0, n, time * 100 / 9, 0);
                }
                let mut view = None;
                loop {
                    let mut info = Info::default();
                    match AMediaCodec_dequeueOutputBuffer(self.codec, &mut info, 0) {
                        -2 => {
                            let f = AMediaCodec_getOutputFormat(self.codec);
                            let get = |k: &std::ffi::CStr| {
                                let mut v = 0;
                                AMediaFormat_getInt32(f, k.as_ptr(), &mut v).then_some(v as usize)
                            };
                            if let Some(w) = get(c"width") {
                                self.width = w;
                                self.stride = w
                            }
                            if let Some(h) = get(c"height") {
                                self.height = h
                            }
                            if let Some(s) = get(c"stride").filter(|s| *s > 0) {
                                self.stride = s
                            }
                            AMediaFormat_delete(f);
                        }
                        -3 => {}
                        i if i >= 0 => {
                            if wanted {
                                let mut size = 0;
                                let at =
                                    AMediaCodec_getOutputBuffer(self.codec, i as usize, &mut size);
                                let from = (info.offset.max(0) as usize).min(size);
                                if !at.is_null() {
                                    view = Some(crate::motion::shrink(
                                        std::slice::from_raw_parts(at.add(from), size - from),
                                        self.width,
                                        self.height,
                                        self.stride,
                                    ))
                                }
                            }
                            AMediaCodec_releaseOutputBuffer(self.codec, i as usize, false);
                        }
                        -1 => return Ok(view),
                        e => return Err(format!("decoder stopped ({e})")),
                    }
                }
            }
        }
    }
    impl Drop for Decoder {
        fn drop(&mut self) {
            unsafe {
                AMediaCodec_stop(self.codec);
                AMediaCodec_delete(self.codec);
            }
        }
    }
}
#[cfg(windows)]
pub use system::free_space;
pub use system::Decoder;

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    #[test]
    fn h265() {
        let clip = crate::mp4::tests::h265_clip();
        // Machines without the extension only get the message.
        let mut d = match super::Decoder::new(320, 180, true) {
            Ok(d) => d,
            Err(e) => {
                println!("skipped: {e}");
                return assert!(e.contains("HEVC Video Extensions"));
            }
        };
        let views: Vec<_> = clip
            .iter()
            .enumerate()
            .filter_map(|(i, p)| d.decode(p, i as u64 * 6000, true).unwrap())
            .collect();
        println!("{} pictures of {} blocks", views.len(), views[0].len());
        assert!(
            views.len() > 5
                && views.iter().all(|v| v.len() % 40 == 0
                    && (22..=24).contains(&(v.len() / 40))
                    && v.iter().max() > v.iter().min())
        );
    }
}
