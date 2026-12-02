//! ffmpeg 异步解码：rawvideo rgb24 → 帧队列。支持实时播放、seek、逐帧。
use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

/// 统一创建子进程：Windows 下强制隐藏控制台窗口。
/// 任何 Command::new() 都必须走这里 —— GUI 子系统进程直接 spawn 控制台程序会为每个子进程弹 CMD 窗口。
fn new_cmd<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// 解码后的单帧（RGB24，row-major）
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub pts: f64,
}

/// 来自解码线程的信号
#[allow(dead_code)]
pub enum DecoderMsg {
    Frame(Frame),
    Eof,
    Err(String),
    /// 报告探测到的元数据
    Meta { width: u32, height: u32, duration: f64, fps: f64 },
}

/// 每个视频一路解码器
pub struct VideoDecoder {
    ffmpeg: PathBuf,
    file: Option<PathBuf>,
    /// 预览分辨率（等比缩放的最大边），0 = 原尺寸
    pub preview_max: u32,
    tx: Option<mpsc::Sender<()>>, // 发给解码线程的停止信号
    rx: Option<Receiver<DecoderMsg>>,
    worker: Option<JoinHandle<()>>,
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub fps: f64,
    pub playing: bool,
    pub time: f64,
    /// 已解码但还没显示的帧（逐帧/暂停时用）
    pending: Vec<Frame>,
}

impl VideoDecoder {
    pub fn new(ffmpeg: PathBuf) -> Self {
        Self {
            ffmpeg, file: None, preview_max: 960,
            tx: None, rx: None, worker: None,
            width: 0, height: 0, duration: 0.0, fps: 30.0,
            playing: false, time: 0.0, pending: Vec::new(),
        }
    }

    /// 载入新文件：只探测元数据，不启动解码线程（载入后保持暂停，等手动播放）
    pub fn load(&mut self, path: &Path) -> Result<()> {
        self.stop();
        let meta = probe(&self.ffmpeg, path)?;
        self.file = Some(path.to_path_buf());
        self.width = meta.0;
        self.height = meta.1;
        self.duration = meta.2;
        self.fps = if meta.3 > 0.0 { meta.3 } else { 30.0 };
        self.time = 0.0;
        self.playing = false;
        self.pending.clear();
        Ok(())
    }

    /// 从指定时间开始持续解码（实时播放）
    pub fn start_from(&mut self, time: f64) -> Result<()> {
        self.stop();
        let Some(file) = self.file.clone() else { bail!("未载入视频") };
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
let (msg_tx, msg_rx) = mpsc::sync_channel::<DecoderMsg>(3);
        let ffmpeg = self.ffmpeg.clone();
        let max = self.preview_max;
        let fps = self.fps;
        let w = self.width;
        let h = self.height;
        let _ = (w, h, fps); // 由探测值推导，线程内重新从帧数据读
        let worker = thread::spawn(move || {
            decode_loop(ffmpeg, file, time, max, stop_rx, msg_tx);
        });
        self.tx = Some(stop_tx);
        self.rx = Some(msg_rx);
        self.worker = Some(worker);
        self.time = time;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.playing = false;
        if let Some(tx) = self.tx.take() { let _ = tx.send(()); }
        if let Some(rx) = &self.rx { while rx.try_recv().is_ok() {} }
        if let Some(w) = self.worker.take() { let _ = w.join(); }
        self.rx = None;
        self.pending.clear();
    }

    /// 取「最接近 target 时间」的一帧。两路用同一个 target 选帧，误差不超过半个帧间隔。
    /// 取「最新帧」会让两边各自跟随解码进度，即使有 -re 仍会差几帧。
    pub fn poll_at(&mut self, target: f64) -> Option<Frame> {
        let mut best: Option<Frame> = None;
        let mut best_diff = f64::INFINITY;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    DecoderMsg::Frame(f) => {
                        let d = (f.pts - target).abs();
                        if d < best_diff { best_diff = d; best = Some(f); }
                    }
                    DecoderMsg::Eof | DecoderMsg::Err(_) => break,
                    DecoderMsg::Meta { .. } => {}
                }
            }
        }
        if let Some(f) = best {
            self.time = f.pts;
            self.pending.clear();
            Some(f)
        } else if !self.playing && !self.pending.is_empty() {
            Some(self.pending.remove(0))
        } else {
            None
        }
    }

    /// 抓指定时间的一帧后立刻停止解码线程。
    /// 用于载入后显示首帧、暂停态 seek、逐帧 —— 这些场景不需要连续解码。
    pub fn grab_at(&mut self, t: f64) -> Result<Option<Frame>> {
        if self.duration <= 0.0 { return Ok(None); }
        let t = t.clamp(0.0, (self.duration - 0.01).max(0.0));
        self.start_from(t)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = None;
        while std::time::Instant::now() < deadline {
            if let Some(f) = self.poll_at(t) {
                got = Some(f);
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        self.stop();
        if got.is_none() { bail!("抓帧超时"); }
        Ok(got)
    }

}

impl Drop for VideoDecoder {
    fn drop(&mut self) { self.stop(); }
}

/// ffprobe：宽、高、时长、帧率
fn probe(ffmpeg: &Path, file: &Path) -> Result<(u32, u32, f64, f64)> {
    // 优先用同目录 ffprobe
    let ffprobe = ffmpeg.with_file_name("ffprobe").with_extension(
        std::env::consts::EXE_EXTENSION
    );
    let out = new_cmd(&ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries",
               "stream=width,height,avg_frame_rate:format=duration",
               "-of", "json"])
        .arg(file)
        .output()
        .with_context(|| format!("ffprobe 失败: {}", ffprobe.display()))?;
    let txt = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&txt).context("解析 ffprobe JSON 失败")?;
    let s = &v["streams"][0];
    let width = s["width"].as_u64().context("无宽度")? as u32;
    let height = s["height"].as_u64().context("无高度")? as u32;
    let duration = v["format"]["duration"].as_str()
        .and_then(|x| x.parse().ok()).unwrap_or(0.0);
    let fps = s["avg_frame_rate"].as_str()
        .and_then(|r| {
            let mut it = r.split('/');
            let a: f64 = it.next()?.parse().ok()?;
            let b: f64 = it.next()?.parse().ok()?;
            if b > 0.0 { Some(a / b) } else { None }
        })
        .unwrap_or(30.0);
    Ok((width, height, duration, fps))
}

/// 解码线程主体
fn decode_loop(
    ffmpeg: PathBuf,
    file: PathBuf,
    start: f64,
    preview_max: u32,
    stop_rx: Receiver<()>,
    msg_tx: SyncSender<DecoderMsg>,
) {
    // 探测实际尺寸以计算缩放
    let meta = probe(&ffmpeg, &file).ok();
    let (sw, sh) = meta.map(|m| (m.0, m.1)).unwrap_or((1920, 1080));
    let scale = if preview_max > 0 && sw.max(sh) > preview_max {
        preview_max as f64 / sw.max(sh) as f64
    } else { 1.0 };
    let w = ((sw as f64 * scale) as u32).max(2) & !1;
    let h = ((sh as f64 * scale) as u32).max(2) & !1;
    let frame_bytes = (w * h * 3) as usize;

    let mut cmd = new_cmd(&ffmpeg);
    cmd.args([
        "-hide_banner", "-loglevel", "error", "-nostdin",
        // 按原生帧率输出：全速解码会让 channel 里塞的是「解码进度」而非「播放时间」，
        // A/B 两路速度稍有差异就进度漂移。播放场景必须实时吐帧。
        "-re",
        "-ss", &start.to_string(),
        "-i", &file.display().to_string(),
        "-vf", &format!("scale={w}:{h}"),
        "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
    ])
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .stdout(Stdio::piped());
    let mut child: Child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => { let _ = msg_tx.try_send(DecoderMsg::Err(e.to_string())); return; }
    };
    let _ = msg_tx.try_send(DecoderMsg::Meta {
        width: w, height: h,
        duration: meta.map(|m| m.2).unwrap_or(0.0),
        fps: meta.map(|m| m.3).unwrap_or(30.0),
    });
    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => { let _ = child.kill(); return; }
    };

    let mut buf = vec![0u8; frame_bytes];
    let mut pts = start;
    let fps = meta.map(|m| m.3).unwrap_or(30.0);
    loop {
        if stop_rx.try_recv().is_ok() { break; }
        let mut filled = 0usize;
        while filled < frame_bytes {
            match stdout.read(&mut buf[filled..]) {
                Ok(0) => { filled = frame_bytes; break; }
                Ok(n) => filled += n,
                Err(_) => { filled = frame_bytes; break; }
            }
            if stop_rx.try_recv().is_ok() { break; }
        }
        if filled < frame_bytes { break; }
        let frame = Frame {
            width: w, height: h,
            rgb: buf.clone(),
            pts,
        };
        if msg_tx.try_send(DecoderMsg::Frame(frame)).is_err() {
            // channel 满：播放端跟不上，丢弃该帧并立刻检查停止信号
            continue;
        }
        pts += 1.0 / fps.max(1.0);
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = msg_tx.try_send(DecoderMsg::Eof);
}

/// 找 ffmpeg：优先同目录，其次 PATH
pub fn find_ffmpeg() -> Option<PathBuf> {
    let candidates = [
        r"E:/AI-models/ffmpeg-v1/ffmpeg-master-latest-win64-gpl-shared/bin/ffmpeg.exe",
        r"E:/FFMPEG/bin/ffmpeg.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() { return Some(p); }
    }
    // PATH
    if let Ok(paths) = std::env::var("PATH") {
        for dir in paths.split(';') {
            let p = Path::new(dir).join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
            if p.is_file() { return Some(p); }
        }
    }
    None
}

/// 供 GUI 读取文件扩展名过滤
pub fn video_filter() -> &'static [&'static str] {
    &["mp4", "mkv", "mov", "avi", "webm", "ts", "flv", "wmv", "mpg", "m4v"]
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_real_video() {
        let ffmpeg = PathBuf::from(
            r"E:/AI-models/ffmpeg-v1/ffmpeg-master-latest-win64-gpl-shared/bin/ffmpeg.exe"
        );
        let file = PathBuf::from(
            r"E:/AI-models/_artifacts/_batch_test_26492Q4_批处理素材/clips/clip01.mkv"
        );
        if !ffmpeg.is_file() || !file.is_file() { return; }
        let (w, h, dur, fps) = probe(&ffmpeg, &file).unwrap();
        assert!(w > 0 && h > 0, "尺寸无效 {w}x{h}");
        assert!(dur > 50.0 && dur < 70.0, "时长异常 {dur}");
        assert!(fps > 0.0 && fps < 120.0, "帧率异常 {fps}");
    }

    #[test]
    fn poll_at_picks_closest_frame() {
        let mut d = VideoDecoder::new(PathBuf::from("ffmpeg"));
        let (tx, rx) = mpsc::sync_channel::<DecoderMsg>(8);
        for pts in [0.0, 0.5, 1.0, 2.0] {
            tx.send(DecoderMsg::Frame(Frame {
                width: 2, height: 2, rgb: vec![0; 12], pts,
            })).unwrap();
        }
        d.rx = Some(rx);
        let f = d.poll_at(1.2).unwrap();
        assert!((f.pts - 1.0).abs() < 1e-6,
            "应选最接近 1.2 的帧（1.0），得到 {}", f.pts);
    }

    #[test]
    fn decode_first_frames() {
        let ffmpeg = PathBuf::from(
            r"E:/AI-models/ffmpeg-v1/ffmpeg-master-latest-win64-gpl-shared/bin/ffmpeg.exe"
        );
        let file = PathBuf::from(
            r"E:/AI-models/_artifacts/_batch_test_26492Q4_批处理素材/clips/clip01.mkv"
        );
        if !ffmpeg.is_file() || !file.is_file() { return; }
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (msg_tx, msg_rx) = mpsc::sync_channel::<DecoderMsg>(3);
        let ff = ffmpeg.clone();
        let f = file.clone();
        let handle = thread::spawn(move || decode_loop(ff, f, 1.0, 320, stop_rx, msg_tx));
        let mut frames = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while frames < 3 && std::time::Instant::now() < deadline {
            if let Ok(msg) = msg_rx.try_recv() {
                match msg {
                    DecoderMsg::Frame(fr) => {
                        assert!(fr.width > 0 && fr.height > 0);
                        assert_eq!(fr.rgb.len(), (fr.width * fr.height * 3) as usize);
                        frames += 1;
                    }
                    DecoderMsg::Err(e) => panic!("解码错误: {e}"),
                    _ => {}
                }
            } else {
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let _ = stop_tx.send(());
        let _ = handle.join();
        assert!(frames >= 3, "只解出 {frames} 帧");
    }
}
