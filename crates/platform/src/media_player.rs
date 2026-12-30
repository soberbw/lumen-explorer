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
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface;
use windows::core::{HSTRING, IInspectable, Interface};

use crate::thumbs::PreviewBitmap;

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
    Toggle,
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
}

static PLAYER_GEN: AtomicU64 = AtomicU64::new(1);

impl NativeMediaPlayer {
    /// Opens `path` asynchronously on a dedicated COM worker thread and optionally starts playback.
    pub fn open(path: PathBuf, is_video: bool, autoplay: bool) -> Arc<Self> {
        let my_gen = PLAYER_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let snapshot = Arc::new(Mutex::new(MediaPlaybackSnapshot {
            path: path.clone(),
            is_video,
            ready: false,
            want_play: autoplay,
            playing: false,
            ended: false,
            position_ms: 0,
            duration_ms: 0,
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
        let (tx, rx) = mpsc::channel();

        let snap_bg = Arc::clone(&snapshot);
        let alive_bg = Arc::clone(&alive);
        let gen_bg = Arc::clone(&generation);
        std::thread::Builder::new()
            .name("lumen-media-player".into())
            .spawn(move || {
                run_player_thread(path, is_video, autoplay, my_gen, gen_bg, alive_bg, rx, snap_bg);
            })
            .ok();

        Arc::new(Self {
            tx,
            snapshot,
            alive,
            generation,
            my_gen,
        })
    }

    pub fn play(&self) {
        let _ = self.tx.send(PlayerCmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(PlayerCmd::Pause);
    }

    pub fn toggle(&self) {
        let _ = self.tx.send(PlayerCmd::Toggle);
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

        if let Ok(session) = player.PlaybackSession() {
            let state = session.PlaybackState().unwrap_or(MediaPlaybackState::None);
            let dur_100ns = session.NaturalDuration().map(|t| t.Duration).unwrap_or(0).max(0);
            let pos_100ns = session.Position().map(|t| t.Duration).unwrap_or(0).max(0);
            let dur_ms = (dur_100ns / 10_000) as u64;
            let pos_ms = (pos_100ns / 10_000) as u64;
            let vid_w = session.NaturalVideoWidth().unwrap_or(0);
            let vid_h = session.NaturalVideoHeight().unwrap_or(0);
            let is_playing = state == MediaPlaybackState::Playing;
            let is_ready = (state != MediaPlaybackState::None && state != MediaPlaybackState::Opening)
                || dur_ms > 0
                || vid_w > 0;
            let ended = !is_playing && want_play && dur_ms > 0 && pos_ms + 150 >= dur_ms;
            if ended {
                want_play = false;
            } else if want_play && state == MediaPlaybackState::Paused {
                // Retry Play once MediaOpened transitioned from Opening -> Paused cleanly.
                let _ = player.Play();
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
            st.want_play = want_play;
            st.playing = is_playing;
            st.ended = ended;
            st.position_ms = pos_ms.min(dur_ms.max(pos_ms));
            st.duration_ms = dur_ms;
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
        PlayerCmd::Toggle => {
            if *want_play {
                *want_play = false;
                let _ = player.SetAutoPlay(false);
                let _ = player.Pause();
                snap.lock().want_play = false;
            } else {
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
                    let dur = session
                        .NaturalDuration()
                        .map(|t| (t.Duration.max(0) / 10_000) as u64)
                        .unwrap_or(0);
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
}
