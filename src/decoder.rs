//! Windows Media Foundation の HEVC (H.265) デコーダ MFT を使った同期デコーダ。
//! 入力は Annex B 形式 (スタートコード付き、キーフレームに VPS/SPS/PPS を含む) のアクセスユニット。
//! 出力は NV12。

use anyhow::{Context, Result, bail};
use std::mem::ManuallyDrop;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};

/// NV12 フレームへの参照。
pub struct Nv12<'a> {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub y: &'a [u8],
    pub uv: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
struct OutFormat {
    width: u32,
    height: u32,
    stride: u32,
    sample_size: u32,
    provides_samples: bool,
}

pub struct HevcDecoder {
    mft: IMFTransform,
    out: Option<OutFormat>,
    timestamp: i64,
}

/// スレッドごとに一度だけ COM / MF を初期化する。
fn init_mf() -> Result<()> {
    thread_local!(static INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if INIT.get() {
        return Ok(());
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).context("MFStartup に失敗")?;
    }
    INIT.set(true);
    Ok(())
}

impl HevcDecoder {
    pub fn new() -> Result<Self> {
        init_mf()?;
        unsafe {
            let input = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_HEVC,
            };
            let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
                Some(&input),
                None,
                &mut activates,
                &mut count,
            )
            .context("MFTEnumEx に失敗")?;
            if count == 0 || activates.is_null() {
                bail!(
                    "HEVC デコーダが見つかりません。Microsoft Store の「HEVC ビデオ拡張機能」をインストールしてください。"
                );
            }
            let list = std::slice::from_raw_parts_mut(activates, count as usize);
            let mft: Result<IMFTransform> = list[0]
                .as_ref()
                .context("IMFActivate が null")?
                .ActivateObject()
                .context("HEVC デコーダの生成に失敗");
            for a in list.iter_mut() {
                drop(a.take());
            }
            CoTaskMemFree(Some(activates as *const _));
            let mft = mft?;

            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_HEVC)?;
            // 仮の解像度。実際の解像度が異なれば MF_E_TRANSFORM_STREAM_CHANGE で再交渉される。
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, (1920u64 << 32) | 1080)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &in_type, 0).context("入力形式 (HEVC) の設定に失敗")?;

            let mut dec = Self { mft, out: None, timestamp: 0 };
            dec.negotiate_output()?;
            // 出力形式が未確定の段階では失敗することがあるが、デコード自体は可能。
            let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(dec)
        }
    }

    /// 出力形式として NV12 を選ぶ。
    fn negotiate_output(&mut self) -> Result<()> {
        unsafe {
            let mut i = 0;
            let ty = loop {
                let t = self
                    .mft
                    .GetOutputAvailableType(0, i)
                    .context("NV12 出力形式が見つかりません")?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    break t;
                }
                i += 1;
            };
            self.mft.SetOutputType(0, &ty, 0)?;

            let size = ty.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (coded_w, coded_h) = ((size >> 32) as u32, size as u32);
            let mut width = coded_w;
            let mut height = coded_h;
            let mut area = MFVideoArea::default();
            let bytes = std::slice::from_raw_parts_mut(
                &mut area as *mut MFVideoArea as *mut u8,
                std::mem::size_of::<MFVideoArea>(),
            );
            if ty.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok()
                && area.Area.cx > 0
                && area.Area.cy > 0
            {
                width = area.Area.cx as u32;
                height = area.Area.cy as u32;
            }
            let stride = ty
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|s| (s as i32).unsigned_abs())
                .unwrap_or(coded_w)
                .max(coded_w);

            let info = self.mft.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32
                != 0;
            let sample_size = info.cbSize.max(stride * coded_h * 3 / 2);

            self.out = Some(OutFormat { width, height, stride, sample_size, provides_samples });
            Ok(())
        }
    }

    /// 1 アクセスユニットを入力し、得られたフレームごとに `on_frame` を呼ぶ。
    pub fn decode(&mut self, data: &[u8], on_frame: &mut dyn FnMut(&Nv12)) -> Result<()> {
        let sample = unsafe {
            let buf = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(data.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(self.timestamp)?;
            s.SetSampleDuration(333_333)?;
            self.timestamp += 333_333;
            s
        };
        unsafe {
            match self.mft.ProcessInput(0, &sample, 0) {
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.drain(on_frame)?;
                    self.mft.ProcessInput(0, &sample, 0)?;
                }
                r => r.context("ProcessInput に失敗")?,
            }
        }
        self.drain(on_frame)
    }

    fn drain(&mut self, on_frame: &mut dyn FnMut(&Nv12)) -> Result<()> {
        loop {
            let provided = match self.out {
                Some(o) if !o.provides_samples => Some(unsafe {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(o.sample_size)?)?;
                    s
                }),
                _ => None,
            };
            let mut odb = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(provided),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = unsafe { self.mft.ProcessOutput(0, &mut odb, &mut status) };
            let sample = unsafe { ManuallyDrop::take(&mut odb[0].pSample) };
            drop(unsafe { ManuallyDrop::take(&mut odb[0].pEvents) });
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        self.emit(&s, on_frame)?;
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.negotiate_output()?,
                Err(e) if e.code() == MF_E_TRANSFORM_TYPE_NOT_SET => {
                    // まだ出力形式が決まっていない: 交渉できなければ次の入力を待つ
                    if self.negotiate_output().is_err() {
                        return Ok(());
                    }
                }
                Err(e) => return Err(e).context("ProcessOutput に失敗"),
            }
        }
    }

    fn emit(&mut self, sample: &IMFSample, on_frame: &mut dyn FnMut(&Nv12)) -> Result<()> {
        let Some(o) = self.out else { return Ok(()) };
        unsafe {
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize);
            let stride = o.stride as usize;
            // Y 平面の行数 (パディング込み) をバッファ長から求める。
            let alloc_h = data.len() * 2 / 3 / stride;
            let (w, h) = (o.width as usize, o.height as usize);
            if alloc_h >= h && data.len() >= stride * alloc_h + stride * h.div_ceil(2) {
                on_frame(&Nv12 {
                    width: w,
                    height: h,
                    stride,
                    y: &data[..stride * h],
                    uv: &data[stride * alloc_h..],
                });
            }
            buf.Unlock()?;
        }
        Ok(())
    }
}
