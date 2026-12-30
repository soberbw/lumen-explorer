use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlaybackState, MediaPlayer, MediaPlayerFailedEventArgs};
use windows::Storage::StorageFile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSample, IMFSourceReader, MFCreateMediaType, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFSTARTUP_LITE, MFShutdown, MFStartup, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_PD_DURATION, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_VERSION, MFAudioFormat_Float,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VT_I8;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface;
use windows::core::{GUID, HSTRING, IInspectable, Interface, PCWSTR};

use crate::thumbs::PreviewBitmap;
use crate::wide::wide;

fn sanitize_duration_ms(ms: u64) -> u64 {
    if ms >= 365 * 86_400_000 { 0 } else { ms }
}

/// Reads exact duration in ms from MP4 / fragmented M4A (`moov/mdhd` timescale + `mvhd` or last `moof/traf/tfdt`),
/// covering fragmented voice recordings where Windows `NaturalDuration` / `MF_PD_DURATION` returns 0 or `i64::MAX`.
pub fn probe_mp4_fragment_duration_ms(path: &Path) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "m4a" | "mp4" | "m4v" | "mov" | "3gp") {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let file_len = f.metadata().ok()?.len();
    if file_len < 32 {
        return None;
    }
    let mut pos = 0u64;
    let mut hdr = [0u8; 16];
    let mut moov_bytes = Vec::new();
    let mut last_moof: Option<(u64, u64)> = None;
    let mut iters = 0usize;
    while pos + 8 <= file_len && iters < 256 {
        iters += 1;
        f.seek(SeekFrom::Start(pos)).ok()?;
        if f.read_exact(&mut hdr[..8]).is_err() {
            break;
        }
        let sz32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let tp: [u8; 4] = hdr[4..8].try_into().ok()?;
        let sz = if sz32 == 1 {
            if f.read_exact(&mut hdr[8..16]).is_err() {
                break;
            }
            u64::from_be_bytes([
                hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
            ])
        } else if sz32 == 0 {
            file_len - pos
        } else {
            sz32
        };
        if sz < 8 || pos.saturating_add(sz) > file_len {
            break;
        }
        if &tp == b"moov" && sz <= 2 * 1024 * 1024 {
            moov_bytes.resize(sz as usize, 0);
            f.seek(SeekFrom::Start(pos)).ok()?;
            f.read_exact(&mut moov_bytes).ok()?;
            pos += sz;
            break;
        } else if &tp == b"moof" {
            last_moof = Some((pos, sz));
        }
        pos += sz;
    }

    if !moov_bytes.is_empty() && pos < file_len {
        let tail_start = file_len.saturating_sub(64 * 1024).max(pos);
        let tail_len = (file_len - tail_start) as usize;
        if tail_len >= 24 {
            let mut tail = vec![0u8; tail_len];
            f.seek(SeekFrom::Start(tail_start)).ok()?;
            if f.read_exact(&mut tail).is_ok() {
                for off in (4..=tail.len().saturating_sub(20)).rev() {
                    if &tail[off..off + 4] == b"moof" {
                        let box_start = off - 4;
                        let bsz = u32::from_be_bytes([
                            tail[box_start],
                            tail[box_start + 1],
                            tail[box_start + 2],
                            tail[box_start + 3],
                        ]) as u64;
                        if bsz >= 24 && (box_start as u64) + bsz <= (tail.len() as u64) {
                            last_moof = Some((tail_start + box_start as u64, bsz));
                            break;
                        }
                    }
                }
            }
        }
    }

    if last_moof.is_none() && pos < file_len {
        let mut scan_iters = 0usize;
        while pos + 8 <= file_len && scan_iters < 200_000 {
            scan_iters += 1;
            f.seek(SeekFrom::Start(pos)).ok()?;
            if f.read_exact(&mut hdr[..8]).is_err() {
                break;
            }
            let sz32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
            let tp: [u8; 4] = hdr[4..8].try_into().ok()?;
            let sz = if sz32 == 1 {
                if f.read_exact(&mut hdr[8..16]).is_err() {
                    break;
                }
                u64::from_be_bytes([
                    hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
                ])
            } else if sz32 == 0 {
                file_len - pos
            } else {
                sz32
            };
            if sz < 8 || pos.saturating_add(sz) > file_len {
                break;
            }
            if &tp == b"moof" {
                last_moof = Some((pos, sz));
            }
            pos += sz;
        }
    }

    if let Some((mp, msz)) = last_moof {
        if let Some(i) = moov_bytes.windows(4).position(|w| w == b"mdhd") {
            let ver = *moov_bytes.get(i + 4)?;
            let timescale = if ver == 1 {
                u32::from_be_bytes(moov_bytes.get(i + 24..i + 28)?.try_into().ok()?)
            } else {
                u32::from_be_bytes(moov_bytes.get(i + 16..i + 20)?.try_into().ok()?)
            };
            if timescale > 0 {
                let mut mb = vec![0u8; (msz as usize).min(4096)];
                f.seek(SeekFrom::Start(mp)).ok()?;
                f.read_exact(&mut mb).ok()?;
                if let Some(ti) = mb.windows(4).position(|w| w == b"tfdt") {
                    let tver = *mb.get(ti + 4)?;
                    let base_dt = if tver == 1 {
                        u64::from_be_bytes(mb.get(ti + 8..ti + 16)?.try_into().ok()?)
                    } else {
                        u32::from_be_bytes(mb.get(ti + 8..ti + 12)?.try_into().ok()?) as u64
                    };
                    let ms = (base_dt as u128 * 1000 / timescale as u128) as u64;
                    let clean = sanitize_duration_ms(ms);
                    if clean > 0 {
                        return Some(clean);
                    }
                }
            }
        }
    }

    if let Some(i) = moov_bytes.windows(4).position(|w| w == b"mvhd") {
        let ver = *moov_bytes.get(i + 4)?;
        let (ts, dur) = if ver == 1 {
            let ts = u32::from_be_bytes(moov_bytes.get(i + 24..i + 28)?.try_into().ok()?);
            let dur = u64::from_be_bytes(moov_bytes.get(i + 28..i + 36)?.try_into().ok()?);
            (ts, dur)
        } else {
            let ts = u32::from_be_bytes(moov_bytes.get(i + 16..i + 20)?.try_into().ok()?);
            let dur = u32::from_be_bytes(moov_bytes.get(i + 20..i + 24)?.try_into().ok()?) as u64;
            (ts, dur)
        };
        if ts > 0 && dur > 0 {
            let ms = (dur as u128 * 1000 / ts as u128) as u64;
            let clean = sanitize_duration_ms(ms);
            if clean > 0 {
                return Some(clean);
            }
        }
    }

    None
}

/// Extracts normalized RMS/peak amplitude bars (`0.08..=1.0`) and valid duration (ms) from any audio file
/// via Media Foundation `IMFSourceReader`. Uses evenly spaced seeks when duration is known so long tracks
/// complete in tens of milliseconds without decoding the full file.
pub fn extract_audio_waveform(
    path: &Path,
    num_bars: usize,
    cancel: &AtomicBool,
) -> Option<(Vec<f32>, u64)> {
    let bars = num_bars.clamp(24, 160);
    if cancel.load(Ordering::Relaxed) || !path.is_file() {
        return None;
    }

    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComGuard(com_hr.is_ok());

    unsafe {
        if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
            return None;
        }
        struct MfGuard;
        impl Drop for MfGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
        let _mf = MfGuard;

        let w = wide(path);
        let reader: IMFSourceReader = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None).ok()?;
        let out_type: IMFMediaType = MFCreateMediaType().ok()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).ok()?;
        reader
            .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &out_type)
            .ok()?;

        let dur_100ns = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|mut pv| {
                let v = match pv.Anonymous.Anonymous.vt.0 {
                    21 => pv.Anonymous.Anonymous.Anonymous.uhVal,
                    20 => pv.Anonymous.Anonymous.Anonymous.hVal.max(0) as u64,
                    _ => 0,
                };
                let _ = PropVariantClear(&mut pv);
                Some(v)
            })
            .unwrap_or(0);
        let mf_dur_ms = sanitize_duration_ms(dur_100ns / 10_000);
        let dur_ms = if mf_dur_ms > 0 {
            mf_dur_ms
        } else {
            probe_mp4_fragment_duration_ms(path).unwrap_or(0)
        };
        let eff_dur_100ns = if dur_100ns > 0 && mf_dur_ms > 0 {
            dur_100ns
        } else {
            dur_ms.saturating_mul(10_000)
        };

        let read_chunk_rms = |reader: &IMFSourceReader, max_samples: usize| -> Option<f32> {
            let mut sum_sq = 0.0f64;
            let mut count = 0usize;
            for _ in 0..max_samples {
                let mut flags = 0u32;
                let mut sample_opt: Option<IMFSample> = None;
                if reader
                    .ReadSample(
                        MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                        0,
                        None,
                        Some(&mut flags),
                        None,
                        Some(&mut sample_opt),
                    )
                    .is_err()
                {
                    break;
                }
                if let Some(sample) = sample_opt {
                    if let Ok(buf) = sample.ConvertToContiguousBuffer() {
                        let mut ptr: *mut u8 = std::ptr::null_mut();
                        let mut len = 0u32;
                        if buf.Lock(&mut ptr, None, Some(&mut len)).is_ok() && !ptr.is_null() && len >= 4 {
                            let n_f32 = (len as usize) / 4;
                            let floats = std::slice::from_raw_parts(ptr as *const f32, n_f32);
                            for &v in floats.iter().step_by((n_f32 / 256).max(1)) {
                                if v.is_finite() {
                                    let clamped = v.clamp(-1.0, 1.0) as f64;
                                    sum_sq += clamped * clamped;
                                    count += 1;
                                }
                            }
                            let _ = buf.Unlock();
                        }
                    }
                }
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
            }
            (count > 0).then(|| (sum_sq / count as f64).sqrt() as f32)
        };

        let mut raw_peaks = Vec::with_capacity(bars);
        // Use fast seek probing on tracks >= 1.5s; read linearly on tiny clips for exact detail.
        if dur_ms >= 1500 && eff_dur_100ns > 0 {
            let max_seek = eff_dur_100ns.saturating_sub(2_000_000);
            for i in 0..bars {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let pos = ((max_seek as u128 * i as u128) / (bars.max(1) as u128)) as i64;
                let mut pv = PROPVARIANT::default();
                {
                    let inner = &mut *pv.Anonymous.Anonymous;
                    inner.vt = VT_I8;
                    inner.Anonymous.hVal = pos;
                }
                let ok_seek = reader.SetCurrentPosition(&GUID::zeroed(), &pv).is_ok();
                let _ = PropVariantClear(&mut pv);
                let rms = if ok_seek {
                    read_chunk_rms(&reader, 2).unwrap_or(0.0)
                } else {
                    0.0
                };
                raw_peaks.push(rms);
            }
        } else {
            let mut chunk_rms = Vec::with_capacity(512);
            for _ in 0..512 {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let Some(v) = read_chunk_rms(&reader, 1) else {
                    break;
                };
                chunk_rms.push(v);
            }
            if !chunk_rms.is_empty() {
                for b in 0..bars {
                    let s = b * chunk_rms.len() / bars;
                    let e = ((b + 1) * chunk_rms.len() / bars).max(s + 1).min(chunk_rms.len());
                    let peak = chunk_rms[s..e].iter().copied().fold(0.0f32, f32::max);
                    raw_peaks.push(peak);
                }
            }
        }

        if raw_peaks.is_empty() {
            return None;
        }
        let max_v = raw_peaks.iter().copied().fold(0.0f32, f32::max);
        let norm: Vec<f32> = if max_v <= 1e-5 {
            vec![0.12; raw_peaks.len()]
        } else {
            raw_peaks
                .into_iter()
                .map(|v| (v / max_v).powf(0.62).clamp(0.08, 1.0))
                .collect()
        };
        Some((norm, dur_ms))
    }
}

#[derive(Debug, Clone)]
pub struct MediaPlaybackSnapshot {
    pub path: PathBuf,
    pub is_video: bool,
    pub ready: bool,
    pub want_play: bool,
    pub playing: bool,
    pub ended: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub video_width: u32,
    pub video_height: u32,
    pub muted: bool,
    pub volume: f64,
    pub frame: Option<PreviewBitmap>,
    pub frame_seq: u64,
    pub error: Option<String>,
}

enum PlayerCmd {
    Play,
    Pause,
    SeekMs(u64),
    SetMuted(bool),
    SetVolume(f64),
    Shutdown,
}

/// Thread-safe handle to a single-session Windows `MediaPlayer` (audio or D3D11 FrameServer video).
pub struct NativeMediaPlayer {
    tx: Sender<PlayerCmd>,
    snapshot: Arc<Mutex<MediaPlaybackSnapshot>>,
    alive: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    my_gen: u64,
    cmd_epoch: Arc<AtomicU64>,
}

static PLAYER_GEN: AtomicU64 = AtomicU64::new(1);

impl NativeMediaPlayer {
    /// Opens `path` asynchronously on a dedicated COM worker thread and optionally starts playback.
    pub fn open(path: PathBuf, is_video: bool, autoplay: bool) -> Arc<Self> {
        let my_gen = PLAYER_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let probed_dur = probe_mp4_fragment_duration_ms(&path).unwrap_or(0);
        let snapshot = Arc::new(Mutex::new(MediaPlaybackSnapshot {
            path: path.clone(),
            is_video,
            ready: false,
            want_play: autoplay,
            playing: false,
            ended: false,
            position_ms: 0,
            duration_ms: probed_dur,
            video_width: 0,
            video_height: 0,
            muted: false,
            volume: 0.85,
            frame: None,
            frame_seq: 0,
            error: None,
        }));
        let alive = Arc::new(AtomicBool::new(true));
        let generation = Arc::new(AtomicU64::new(my_gen));
        let cmd_epoch = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();

        let snap_bg = Arc::clone(&snapshot);
        let alive_bg = Arc::clone(&alive);
        let gen_bg = Arc::clone(&generation);
        let epoch_bg = Arc::clone(&cmd_epoch);
        std::thread::Builder::new()
            .name("lumen-media-player".into())
            .spawn(move || {
                run_player_thread(path, is_video, autoplay, my_gen, gen_bg, alive_bg, epoch_bg, rx, snap_bg);
            })
            .ok();

        Arc::new(Self {
            tx,
            snapshot,
            alive,
            generation,
            my_gen,
            cmd_epoch,
        })
    }

    pub fn play(&self) {
        self.cmd_epoch.fetch_add(1, Ordering::AcqRel);
        {
            let mut st = self.snapshot.lock();
            st.want_play = true;
            st.ended = false;
        }
        let _ = self.tx.send(PlayerCmd::Play);
    }

    pub fn pause(&self) {
        self.cmd_epoch.fetch_add(1, Ordering::AcqRel);
        {
            let mut st = self.snapshot.lock();
            st.want_play = false;
        }
        let _ = self.tx.send(PlayerCmd::Pause);
    }

    pub fn toggle(&self) {
        let next = !self.snapshot.lock().want_play;
        if next {
            self.play();
        } else {
            self.pause();
        }
    }

    pub fn seek_ms(&self, ms: u64) {
        let _ = self.tx.send(PlayerCmd::SeekMs(ms));
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.tx.send(PlayerCmd::SetMuted(muted));
    }

    pub fn set_volume(&self, volume: f64) {
        let _ = self.tx.send(PlayerCmd::SetVolume(volume.clamp(0.0, 1.0)));
    }

    pub fn stop(&self) {
        self.alive.store(false, Ordering::Release);
        self.generation.store(self.my_gen.wrapping_add(1), Ordering::Release);
        let _ = self.tx.send(PlayerCmd::Shutdown);
    }

    pub fn snapshot(&self) -> MediaPlaybackSnapshot {
        self.snapshot.lock().clone()
    }
}

impl Drop for NativeMediaPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct D3dFrameGrabber {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    width: u32,
    height: u32,
    gpu_tex: Option<ID3D11Texture2D>,
    staging_tex: Option<ID3D11Texture2D>,
    winrt_surface: Option<IDirect3DSurface>,
}

impl D3dFrameGrabber {
    fn new() -> Option<Self> {
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device = None;
        let mut context = None;
        unsafe {
            if D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .is_err()
            {
                device = None;
                context = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .ok()?;
            }
        }
        Some(Self {
            device: device?,
            context: context?,
            width: 0,
            height: 0,
            gpu_tex: None,
            staging_tex: None,
            winrt_surface: None,
        })
    }

    fn ensure_size(&mut self, target_w: u32, target_h: u32) -> bool {
        if target_w == 0 || target_h == 0 {
            return false;
        }
        if self.width == target_w && self.height == target_h && self.winrt_surface.is_some() {
            return true;
        }
        let desc_gpu = D3D11_TEXTURE2D_DESC {
            Width: target_w,
            Height: target_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let desc_stage = D3D11_TEXTURE2D_DESC {
            Width: target_w,
            Height: target_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        unsafe {
            let mut gpu_tex = None;
            if self
                .device
                .CreateTexture2D(&desc_gpu, None, Some(&mut gpu_tex))
                .is_err()
            {
                return false;
            }
            let mut staging_tex = None;
            if self
                .device
                .CreateTexture2D(&desc_stage, None, Some(&mut staging_tex))
                .is_err()
            {
                return false;
            }
            let Some(gpu_tex) = gpu_tex else {
                return false;
            };
            let Some(staging_tex) = staging_tex else {
                return false;
            };
            let Ok(dxgi_surface) = gpu_tex.cast::<IDXGISurface>() else {
                return false;
            };
            let Ok(inspectable) = CreateDirect3D11SurfaceFromDXGISurface(&dxgi_surface) else {
                return false;
            };
            let Ok(winrt_surface) = inspectable.cast::<IDirect3DSurface>() else {
                return false;
            };
            self.width = target_w;
            self.height = target_h;
            self.gpu_tex = Some(gpu_tex);
            self.staging_tex = Some(staging_tex);
            self.winrt_surface = Some(winrt_surface);
            true
        }
    }

    fn capture(&mut self, player: &MediaPlayer, natural_w: u32, natural_h: u32) -> Option<PreviewBitmap> {
        let (target_w, target_h) = fit_video_dimensions(natural_w, natural_h, 1280);
        if !self.ensure_size(target_w, target_h) {
            return None;
        }
        let surf = self.winrt_surface.as_ref()?;
        player.CopyFrameToVideoSurface(surf).ok()?;
        let gpu = self.gpu_tex.as_ref()?;
        let stage = self.staging_tex.as_ref()?;
        unsafe {
            self.context.CopyResource(stage, gpu);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self
                .context
                .Map(stage, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .is_err()
            {
                return None;
            }
            let row_bytes = (target_w as usize) * 4;
            let pitch = mapped.RowPitch as usize;
            let mut out = vec![0u8; row_bytes * (target_h as usize)];
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * (target_h as usize));
            for y in 0..(target_h as usize) {
                let s = y * pitch;
                let d = y * row_bytes;
                out[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
            }
            self.context.Unmap(stage, 0);

            // Guard against uninitialized FrameServer captures (all-zero BGRA -> renders invisible/blank)
            // and fix opaque B8G8R8X8 captures where RGB is valid but alpha is 0.
            let mut any_nonzero_rgb = false;
            let mut any_nonzero_alpha = false;
            let px_count = (target_w as usize) * (target_h as usize);
            let step = (px_count / 256).max(1);
            for pi in (0..px_count).step_by(step) {
                let off = pi * 4;
                if out[off] != 0 || out[off + 1] != 0 || out[off + 2] != 0 {
                    any_nonzero_rgb = true;
                }
                if out[off + 3] != 0 {
                    any_nonzero_alpha = true;
                }
                if any_nonzero_rgb && any_nonzero_alpha {
                    break;
                }
            }
            if !any_nonzero_alpha {
                if !any_nonzero_rgb {
                    return None;
                }
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }

            Some(PreviewBitmap {
                orig_width: natural_w,
                orig_height: natural_h,
                width: target_w,
                height: target_h,
                bgra: Arc::new(out),
            })
        }
    }
}

fn fit_video_dimensions(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let long = w.max(h);
    if long <= max_edge {
        return (w, h);
    }
    let scale = max_edge as f32 / long as f32;
    let tw = ((w as f32 * scale).round() as u32).max(2);
    let th = ((h as f32 * scale).round() as u32).max(2);
    (tw, th)
}

fn is_cancelled(alive: &AtomicBool, cur_gen: &AtomicU64, my_gen: u64) -> bool {
    !alive.load(Ordering::Acquire) || cur_gen.load(Ordering::Acquire) != my_gen
}

fn run_player_thread(
    path: PathBuf,
    is_video: bool,
    autoplay: bool,
    my_gen: u64,
    cur_gen: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    cmd_epoch: Arc<AtomicU64>,
    rx: mpsc::Receiver<PlayerCmd>,
    snap: Arc<Mutex<MediaPlaybackSnapshot>>,
) {
    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComGuard(com_hr.is_ok());

    if is_cancelled(&alive, &cur_gen, my_gen) {
        return;
    }

    let opened = open_player(&path, is_video, autoplay, &snap);
    let (player, mut grabber) = match opened {
        Ok(pair) => pair,
        Err(err) => {
            snap.lock().error = Some(err);
            return;
        }
    };

    if is_cancelled(&alive, &cur_gen, my_gen) {
        let _ = player.Pause();
        let _ = player.Close();
        return;
    }

    let _ = player.SetVolume(0.85);
    let mut want_play = autoplay;
    if want_play {
        let _ = player.Play();
    }

    let mut dirty_seek_frame = true;
    let mut last_frame_time = Instant::now() - Duration::from_secs(1);
    let mut frame_fail_streak = 0u32;

    loop {
        if is_cancelled(&alive, &cur_gen, my_gen) {
            break;
        }
        let loop_epoch = cmd_epoch.load(Ordering::Acquire);

        if let Ok(session) = player.PlaybackSession() {
            let state = session.PlaybackState().unwrap_or(MediaPlaybackState::None);
            let dur_100ns = session.NaturalDuration().map(|t| t.Duration).unwrap_or(0).max(0);
            let pos_100ns = session.Position().map(|t| t.Duration).unwrap_or(0).max(0);
            let raw_dur_ms = (dur_100ns / 10_000) as u64;
            let dur_ms = sanitize_duration_ms(raw_dur_ms);
            let pos_ms = (pos_100ns / 10_000) as u64;
            let vid_w = session.NaturalVideoWidth().unwrap_or(0);
            let vid_h = session.NaturalVideoHeight().unwrap_or(0);
            let is_playing = state == MediaPlaybackState::Playing;
            let is_ready = (state != MediaPlaybackState::None && state != MediaPlaybackState::Opening)
                || dur_ms > 0
                || vid_w > 0;
            let ended = !is_playing && want_play && dur_ms > 0 && pos_ms + 150 >= dur_ms;
            if cmd_epoch.load(Ordering::Acquire) == loop_epoch {
                if ended {
                    want_play = false;
                } else if want_play && state == MediaPlaybackState::Paused {
                    let _ = player.Play();
                } else if !want_play && is_playing {
                    let _ = player.Pause();
                }
            }

            let mut captured = None;
            if is_video && vid_w > 0 && vid_h > 0 && (is_ready || pos_ms > 0) {
                if let Some(ref mut g) = grabber {
                    let should_grab = (is_playing && last_frame_time.elapsed() >= Duration::from_millis(28))
                        || dirty_seek_frame
                        || (frame_fail_streak > 0 && frame_fail_streak <= 12);
                    if should_grab {
                        if let Some(bmp) = g.capture(&player, vid_w, vid_h) {
                            captured = Some(bmp);
                            last_frame_time = Instant::now();
                            dirty_seek_frame = false;
                            frame_fail_streak = 0;
                        } else {
                            frame_fail_streak = frame_fail_streak.saturating_add(1);
                        }
                    }
                }
            }

            let mut st = snap.lock();
            st.ready = is_ready;
            if cmd_epoch.load(Ordering::Acquire) == loop_epoch {
                st.want_play = want_play;
                st.ended = ended;
            }
            st.playing = is_playing;
            let best_dur = st.duration_ms.max(dur_ms);
            st.position_ms = if best_dur > 0 { pos_ms.min(best_dur) } else { pos_ms };
            st.duration_ms = best_dur;
            st.video_width = vid_w;
            st.video_height = vid_h;
            if let Some(bmp) = captured {
                st.frame = Some(bmp);
                st.frame_seq = st.frame_seq.wrapping_add(1);
            }
        }

        if is_cancelled(&alive, &cur_gen, my_gen) {
            break;
        }

        let wait = if want_play {
            Duration::from_millis(if is_video { 28 } else { 50 })
        } else {
            Duration::from_millis(90)
        };

        match rx.recv_timeout(wait) {
            Ok(cmd) => {
                if handle_cmd(cmd, &player, &snap, &mut want_play, &mut dirty_seek_frame) {
                    break;
                }
                while let Ok(more) = rx.try_recv() {
                    if handle_cmd(more, &player, &snap, &mut want_play, &mut dirty_seek_frame) {
                        let _ = player.Pause();
                        let _ = player.Close();
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let _ = player.Pause();
    let _ = player.Close();
}

fn handle_cmd(
    cmd: PlayerCmd,
    player: &MediaPlayer,
    snap: &Arc<Mutex<MediaPlaybackSnapshot>>,
    want_play: &mut bool,
    dirty_seek_frame: &mut bool,
) -> bool {
    match cmd {
        PlayerCmd::Play => {
            if let Ok(session) = player.PlaybackSession() {
                let dur = session.NaturalDuration().map(|t| t.Duration).unwrap_or(0);
                let pos = session.Position().map(|t| t.Duration).unwrap_or(0);
                if dur > 0 && pos + 1_500_000 >= dur {
                    let _ = session.SetPosition(TimeSpan { Duration: 0 });
                }
            }
            *want_play = true;
            let _ = player.SetAutoPlay(true);
            let _ = player.Play();
            let mut st = snap.lock();
            st.want_play = true;
            st.ended = false;
        }
        PlayerCmd::Pause => {
            *want_play = false;
            let _ = player.SetAutoPlay(false);
            let _ = player.Pause();
            snap.lock().want_play = false;
        }
        PlayerCmd::SeekMs(ms) => {
            if let Ok(session) = player.PlaybackSession() {
                let target = (ms as i64).saturating_mul(10_000);
                let _ = session.SetPosition(TimeSpan { Duration: target });
                *dirty_seek_frame = true;
                let mut st = snap.lock();
                st.position_ms = ms;
                st.ended = false;
            }
        }
        PlayerCmd::SetMuted(muted) => {
            let _ = player.SetIsMuted(muted);
            snap.lock().muted = muted;
        }
        PlayerCmd::SetVolume(vol) => {
            let v = vol.clamp(0.0, 1.0);
            let _ = player.SetVolume(v);
            snap.lock().volume = v;
        }
        PlayerCmd::Shutdown => return true,
    }
    false
}

fn path_to_file_uri(path: &Path) -> Option<HSTRING> {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if let Some(unc) = stripped.strip_prefix(r"UNC\") {
        return Some(HSTRING::from(format!("file://{}", unc.replace('\\', "/"))));
    }
    if let Some(unc) = stripped.strip_prefix(r"\\") {
        return Some(HSTRING::from(format!("file://{}", unc.replace('\\', "/"))));
    }
    let normalized = stripped.replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 16);
    encoded.push_str("file:///");
    for &b in normalized.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b':') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    Some(HSTRING::from(encoded))
}

fn open_player(
    path: &Path,
    is_video: bool,
    autoplay: bool,
    snap: &Arc<Mutex<MediaPlaybackSnapshot>>,
) -> Result<(MediaPlayer, Option<D3dFrameGrabber>), String> {
    if !path.exists() {
        return Err("文件不存在或已被移动".into());
    }

    let h_path = HSTRING::from(path.to_string_lossy().as_ref());
    let source = match StorageFile::GetFileFromPathAsync(&h_path).and_then(|op| op.join()) {
        Ok(file) => MediaSource::CreateFromStorageFile(&file)
            .map_err(|e| format!("无法解析媒体流：{e}"))?,
        Err(sf_err) => {
            if let Some(uri) = path_to_file_uri(path).and_then(|u| Uri::CreateUri(&u).ok()) {
                MediaSource::CreateFromUri(&uri)
                    .map_err(|e| format!("无法打开媒体文件：{sf_err} / {e}"))?
            } else {
                return Err(format!("无法打开媒体文件：{sf_err}"));
            }
        }
    };

    let player = MediaPlayer::new().map_err(|e| format!("媒体播放器初始化失败：{e}"))?;
    let _ = player.SetAutoPlay(autoplay);

    let snap_fail = Arc::clone(snap);
    let _ = player.MediaFailed(&TypedEventHandler::<MediaPlayer, MediaPlayerFailedEventArgs>::new(
        move |_sender, args| {
            let msg = args
                .as_ref()
                .and_then(|a| a.ErrorMessage().ok())
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let err_code = args
                .as_ref()
                .and_then(|a| a.ExtendedErrorCode().ok())
                .map(|hr| hr.0 as u32)
                .unwrap_or(0);
            let mut st = snap_fail.lock();
            st.want_play = false;
            st.playing = false;
            st.error = Some(if msg.trim().is_empty() {
                format!("无法播放此媒体文件（0x{err_code:08X}，系统解码器不支持或音频设备未就绪）")
            } else {
                format!("无法播放：{msg}")
            });
            Ok(())
        },
    ));

    let snap_open = Arc::clone(snap);
    let _ = player.MediaOpened(&TypedEventHandler::<MediaPlayer, IInspectable>::new(
        move |sender, _| {
            if let Some(p) = sender.as_ref() {
                if let Ok(session) = p.PlaybackSession() {
                    let dur = sanitize_duration_ms(
                        session
                            .NaturalDuration()
                            .map(|t| (t.Duration.max(0) / 10_000) as u64)
                            .unwrap_or(0),
                    );
                    let vw = session.NaturalVideoWidth().unwrap_or(0);
                    let vh = session.NaturalVideoHeight().unwrap_or(0);
                    let mut st = snap_open.lock();
                    st.ready = true;
                    if dur > 0 {
                        st.duration_ms = dur;
                    }
                    st.video_width = vw;
                    st.video_height = vh;
                    if st.want_play {
                        let _ = p.Play();
                    }
                }
            }
            Ok(())
        },
    ));

    let grabber = if is_video {
        if let Some(g) = D3dFrameGrabber::new() {
            let _ = player.SetIsVideoFrameServerEnabled(true);
            Some(g)
        } else {
            None
        }
    } else {
        None
    };

    player
        .SetSource(&source)
        .map_err(|e| format!("媒体格式不受系统解码器支持：{e}"))?;
    Ok((player, grabber))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_media_file_reports_error_and_stops_cleanly() {
        let player = NativeMediaPlayer::open(
            PathBuf::from(r"C:\__lumen_nonexistent_media_12345__.mp3"),
            false,
            false,
        );
        std::thread::sleep(Duration::from_millis(80));
        let snap = player.snapshot();
        assert!(snap.error.is_some());
        assert!(!snap.playing);
        player.stop();
    }

    #[test]
    fn plays_generated_wav_duration_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("tone.wav");
        // Write a tiny valid 0.1s 8kHz mono PCM WAV
        let sample_rate: u32 = 8000;
        let samples: u32 = 800;
        let data_bytes: u32 = samples * 2;
        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVEfmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&1u16.to_le_bytes()); // Mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        buf.resize(44 + data_bytes as usize, 0);
        std::fs::write(&wav, buf).unwrap();

        let player = NativeMediaPlayer::open(wav, false, false);
        for _ in 0..25 {
            std::thread::sleep(Duration::from_millis(25));
            let s = player.snapshot();
            if s.ready || s.error.is_some() {
                break;
            }
        }
        let s = player.snapshot();
        assert!(s.error.is_none(), "unexpected wav open error: {:?}", s.error);
        player.play();
        std::thread::sleep(Duration::from_millis(80));
        let s2 = player.snapshot();
        assert!(s2.error.is_none(), "unexpected wav play error: {:?}", s2.error);
        player.stop();
    }

    #[test]
    fn extract_audio_waveform_reads_real_peaks() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("pulse.wav");
        let sample_rate: u32 = 16000;
        let samples: u32 = 8000; // 0.5s
        let data_bytes: u32 = samples * 2;
        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVEfmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..samples {
            // Loud burst in middle, quiet at edges
            let env = if i > samples / 3 && i < 2 * samples / 3 { 24000.0 } else { 2000.0 };
            let val = ((i as f32 * 0.25).sin() * env) as i16;
            buf.extend_from_slice(&val.to_le_bytes());
        }
        std::fs::write(&wav, buf).unwrap();

        let cancel = AtomicBool::new(false);
        let (bars, _dur) = extract_audio_waveform(&wav, 48, &cancel).expect("waveform extracted");
        assert_eq!(bars.len(), 48);
        assert!(bars[24] > bars[2], "middle loud burst should exceed edge level: {:?}", &bars);
        assert_eq!(sanitize_duration_ms(i64::MAX as u64 / 10_000), 0);
    }
}
