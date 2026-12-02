use crate::decoder::{self, Frame, VideoDecoder};
use anyhow::Result;
use eframe::egui;
use std::path::PathBuf;

/// 对比模式
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
enum CompareMode {
    /// A / B 两个文件
    #[default]
    TwoFiles,
    /// 同一文件两个时间点
    SameFile,
}

impl CompareMode {
    fn label(self) -> &'static str {
        match self { Self::TwoFiles => "两个文件", Self::SameFile => "同一文件双时间点" }
    }
}

/// 视频纹理缓存
struct VideoTex {
    name: String,
    tex: Option<egui::TextureHandle>,
    frame: Option<Frame>,
    path: Option<PathBuf>,
    decoder: VideoDecoder,
    err: Option<String>,
}

impl VideoTex {
    fn new(ffmpeg: PathBuf, name: &'static str) -> Self {
        Self {
            name: name.into(), tex: None, frame: None, path: None,
            decoder: VideoDecoder::new(ffmpeg), err: None,
        }
    }

    fn load(&mut self, path: PathBuf, ctx: &egui::Context) {
        match self.decoder.load(&path) {
            Ok(()) => {
                self.path = Some(path);
                self.err = None;
                // 载入后只抓首帧显示，不自动播放；解码线程随即停止
                match self.decoder.grab_at(0.0) {
                    Ok(Some(f)) => { self.upload(ctx, &f); self.frame = Some(f); }
                    Ok(None) => {}
                    Err(e) => self.err = Some(e.to_string()),
                }
            }
            Err(e) => { self.err = Some(format!("{e}")); }
        }
    }

    fn upload(&mut self, ctx: &egui::Context, f: &Frame) {
        let img = egui::ColorImage::from_rgb([f.width as usize, f.height as usize], &f.rgb);
        if let Some(t) = &mut self.tex {
            t.set(img, egui::TextureOptions::NEAREST);
        } else {
            self.tex = Some(ctx.load_texture(
                &self.name, img, egui::TextureOptions::NEAREST,
            ));
        }
    }
}

pub struct CompareApp {
    mode: CompareMode,
    a: VideoTex,
    b: VideoTex,
    /// 主画面滑块位置 0..1（分割线在整体宽度中的比例）
    split: f32,
    /// 放大镜内的分割位置，独立于主画面（放大区域的对比焦点通常不同）
    zoom_split: f32,
    /// 放大镜开关
    magnifier: bool,
    /// 放大倍数
    zoom: f32,
    /// 放大镜选区（归一化 0..1）
    crop_x: f32,
    crop_y: f32,
    crop_w: f32,
    crop_h: f32,
    /// 同一文件模式的 B 起点（秒）
    same_b_offset: f32,
    /// 时间轴拖动中
    scrubbing: bool,
    /// 主画面实际显示矩形（letterbox 后）
    disp_rect: Option<egui::Rect>,
    /// 统一主时钟：A 的帧 PTS 推进，B 跟随（同文件模式加偏移）
    master_time: f64,
    /// 播放状态以这里为准；decoder.playing 只表示解码线程是否在跑
    playing: bool,
    /// 主时钟上次推进的时刻，统一节流（避免两路各自节流产生两套时钟）
    last_tick: Option<std::time::Instant>,
}

/// 注入中文字体，否则 egui 默认字体把中文画成方块 □□□
fn setup_fonts(ctx: &egui::Context) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(windir) = std::env::var("WINDIR") {
        let dir = PathBuf::from(windir).join("Fonts");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut misans: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.to_ascii_lowercase().starts_with("misans"))
                        .unwrap_or(false)
                })
                .collect();
            misans.sort();
            candidates.extend(misans);
        }
        candidates.push(dir.join("msyh.ttc"));
        candidates.push(dir.join("simhei.ttf"));
        candidates.push(dir.join("simsun.ttc"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("Microsoft/Windows/Fonts/MiSans VF.ttf"));
    }
    for p in candidates {
        if let Ok(bytes) = std::fs::read(&p) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk".to_owned(),
                egui::FontData::from_owned(bytes).into(),
            );
            if let Some(f) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                f.insert(0, "cjk".to_owned());
            }
            if let Some(f) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                f.push("cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}

impl CompareApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        let ffmpeg = decoder::find_ffmpeg().unwrap_or_default();
        Self {
            mode: CompareMode::TwoFiles,
            a: VideoTex::new(ffmpeg.clone(), "video_a"),
            b: VideoTex::new(ffmpeg.clone(), "video_b"),
            split: 0.5,
            zoom_split: 0.5,
            magnifier: false,
            zoom: 4.0,
            crop_x: 0.35, crop_y: 0.35, crop_w: 0.3, crop_h: 0.3,
            same_b_offset: 1.0,
            scrubbing: false,
            disp_rect: None,
            master_time: 0.0,
            playing: false,
            last_tick: None,
        }
    }

    /// B 的目标时间：同文件模式加偏移，两文件模式与主时钟相同
    fn b_target_time(&self) -> f64 {
        let t = if self.mode == CompareMode::SameFile {
            self.master_time + self.same_b_offset as f64
        } else {
            self.master_time
        };
        t.max(0.0).min(self.b.decoder.duration.max(0.0))
    }

    /// 统一播放：两路同时从主时钟启动；暂停时两路都真正停止解码线程
    fn play_pause(&mut self) {
        if self.playing {
            self.a.decoder.stop();
            self.b.decoder.stop();
            self.playing = false;
        } else {
            let ta = self.master_time.min(self.a.decoder.duration.max(0.0));
            let tb = self.b_target_time();
            if let Err(e) = self.a.start(ta) { self.a.err = Some(e.to_string()); }
            if let Err(e) = self.b.start(tb) { self.b.err = Some(e.to_string()); }
            self.playing = true;
        }
        self.last_tick = None;
    }

    /// 拖动时间轴：两路都停，按主时间各抓一帧，保持暂停状态
    fn seek_both(&mut self, t: f64, ctx: &egui::Context) {
        let was_playing = self.playing;
        self.a.decoder.stop();
        self.b.decoder.stop();
        self.playing = false;
        self.master_time = t.max(0.0).min(self.a.decoder.duration.max(0.0));
        let tb = self.b_target_time();
        if let Ok(Some(f)) = self.a.decoder.grab_at(self.master_time) {
            self.a.upload(ctx, &f); self.a.frame = Some(f);
        }
        if let Ok(Some(f)) = self.b.decoder.grab_at(tb) {
            self.b.upload(ctx, &f); self.b.frame = Some(f);
        }
        self.last_tick = None;
        if was_playing { self.play_pause(); }
    }

    /// 逐帧：主时钟 + 1/fps，两路抓同一时刻的帧
    fn step_both(&mut self, ctx: &egui::Context) {
        self.a.decoder.stop();
        self.b.decoder.stop();
        self.playing = false;
        let step = 1.0 / self.a.decoder.fps.max(1.0);
        self.master_time = (self.master_time + step)
            .min((self.a.decoder.duration - 0.01).max(0.0));
        let tb = self.b_target_time();
        if let Ok(Some(f)) = self.a.decoder.grab_at(self.master_time) {
            self.a.upload(ctx, &f); self.a.frame = Some(f);
        }
        if let Ok(Some(f)) = self.b.decoder.grab_at(tb) {
            self.b.upload(ctx, &f); self.b.frame = Some(f);
        }
        self.last_tick = None;
    }
}

// ---- 扩展 VideoTex 的播放控制 ----
impl VideoTex {
    fn start(&mut self, t: f64) -> Result<()> {
        self.decoder.start_from(t)?;
        self.decoder.playing = true;
        Ok(())
    }
}

impl eframe::App for CompareApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 唯一主时钟：按真实经过时间推进，两路都按「最接近主时钟」取帧。
        // 暂停时完全不取帧 —— 画面停在最后一帧，不再「载入即播放」。
        if self.playing {
            ctx.request_repaint();
            let interval = std::time::Duration::from_secs_f64(1.0 / self.a.decoder.fps.max(1.0));
            let due = self.last_tick.map(|t| t.elapsed() >= interval).unwrap_or(true);
            if due {
                let now = std::time::Instant::now();
                if let Some(last) = self.last_tick {
                    self.master_time += now.duration_since(last).as_secs_f64();
                }
                self.last_tick = Some(now);

                let ta = self.master_time.min(self.a.decoder.duration.max(0.0));
                let tb = self.b_target_time();
                let fa = self.a.decoder.poll_at(ta);
                let fb = self.b.decoder.poll_at(tb);

                // 小偏差由 poll_at 按同一 target 选帧消除；只有 B 严重落后（>2s）才重启
                if (self.b.decoder.time - tb).abs() > 2.0 {
                    if let Err(e) = self.b.start(tb) { self.b.err = Some(e.to_string()); }
                }

                if let Some(f) = fa { self.a.upload(ctx, &f); self.a.frame = Some(f); }
                if let Some(f) = fb { self.b.upload(ctx, &f); self.b.frame = Some(f); }

                // 播到片尾自动暂停
                if self.a.decoder.duration > 0.0
                    && self.master_time >= (self.a.decoder.duration - 0.05).max(0.0)
                {
                    self.a.decoder.stop();
                    self.b.decoder.stop();
                    self.playing = false;
                }
            }
        }

        // ---- 顶部工具条：固定高度，独立面板 ----
        egui::TopBottomPanel::top("toolbar")
            .min_height(64.0)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("模式:");
                    for m in [CompareMode::TwoFiles, CompareMode::SameFile] {
                        if ui.radio_value(&mut self.mode, m, m.label()).clicked()
                            && self.mode == CompareMode::SameFile
                        {
                            if let Some(pa) = self.a.path.clone() { self.b.load(pa, ui.ctx()); }
                        }
                    }
                    ui.separator();
                    if ui.button("选 A…").clicked() {
                        if let Some(pa) = rfd::FileDialog::new()
                            .add_filter("视频", decoder::video_filter()).pick_file()
                        {
                            self.a.load(pa.clone(), ui.ctx());
                            if self.mode == CompareMode::SameFile { self.b.load(pa, ui.ctx()); }
                        }
                    }
                    if self.mode == CompareMode::TwoFiles && ui.button("选 B…").clicked() {
                        if let Some(pb) = rfd::FileDialog::new()
                            .add_filter("视频", decoder::video_filter()).pick_file()
                        {
                            self.b.load(pb, ui.ctx());
                        }
                    }
                    ui.separator();
                    let label = if self.playing { "⏸ 暂停" } else { "▶ 播放" };
                    if ui.button(label).clicked() { self.play_pause(); }
                    if ui.button("⏭ 逐帧").clicked() { self.step_both(ui.ctx()); }
                    ui.separator();
                    ui.checkbox(&mut self.magnifier, "放大镜");
                    if self.magnifier {
                        ui.label("倍数");
                        ui.add(egui::Slider::new(&mut self.zoom, 2.0..=16.0).suffix("x"));
                    }
                    ui.separator();
                    let bt = self.b_target_time();
                    ui.label(format!("{:.2}s | B {:.2}s", self.master_time, bt));
                });
                if let Some(e) = &self.a.err {
                    ui.colored_label(egui::Color32::RED, format!("A: {e}"));
                }
                if let Some(e) = &self.b.err {
                    ui.colored_label(egui::Color32::RED, format!("B: {e}"));
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            // 时间轴
            ui.horizontal(|ui| {
                ui.label("时间轴");
                let max_t = self.a.decoder.duration.max(self.b.decoder.duration).max(0.1) as f32;
                let mut t = self.master_time as f32;
                if ui.add(egui::Slider::new(&mut t, 0.0..=max_t).show_value(false)).changed() {
                    self.scrubbing = true;
                    self.seek_both(t as f64, ui.ctx());
                }
                ui.label(format!("{:.1} / {:.1}s", t, max_t));
            });
            if self.mode == CompareMode::SameFile {
                ui.horizontal(|ui| {
                    ui.label("B 时间点偏移");
                    ui.add(egui::DragValue::new(&mut self.same_b_offset)
                        .speed(0.1).range(-10.0..=10.0).suffix("s"));
                });
            }
            ui.add_space(4.0);

            // 计算剩余空间：主画面 62%，下半 38%
            let avail = ui.available_size();
            let bottom_h = if self.magnifier {
                (avail.y * 0.36).clamp(140.0, 300.0)
            } else { 0.0 };
            let main_h = (avail.y - bottom_h - 8.0).max(160.0);

            let (main_rect, _) = ui.allocate_exact_size(
                egui::vec2(avail.x, main_h), egui::Sense::hover(),
            );
            self.draw_compare(ui, main_rect);

            if self.magnifier {
                ui.add_space(4.0);
                let (bottom_rect, _) = ui.allocate_exact_size(
                    egui::vec2(avail.x, bottom_h), egui::Sense::hover(),
                );
                self.draw_bottom(ui, bottom_rect);
            }
        });
    }
}

impl CompareApp {
    /// 两路视频用同一个 letterbox 矩形绘制，靠 clip_rect 分割。
    /// 这样画面比例正确、分割线与实际切换点严格对齐。
    fn draw_compare(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let split_x = rect.min.x + rect.width() * self.split;

        // 统一显示矩形：取两路纹理的公共尺寸，等比缩放居中（letterbox）
        let (tw, th) = match (&self.a.tex, &self.b.tex) {
            (Some(x), Some(y)) => {
                let [aw, ah] = x.size();
                let [bw, bh] = y.size();
                (aw.max(bw), ah.max(bh))
            }
            (Some(x), _) => { let [w, h] = x.size(); (w, h) }
            (_, Some(y)) => { let [w, h] = y.size(); (w, h) }
            _ => (16, 9),
        };
        let img_ar = tw as f32 / (th as f32).max(1.0);
        let box_ar = rect.width() / rect.height().max(1.0);
        let (dw, dh) = if img_ar > box_ar {
            (rect.width(), rect.width() / img_ar)
        } else {
            (rect.height() * img_ar, rect.height())
        };
        let disp = egui::Rect::from_center_size(
            rect.center(), egui::vec2(dw, dh),
        );
        let uv_full = egui::Rect::from_min_max(
            egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0),
        );

        // 背景
        ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(18));

        // A 只画左半，B 只画右半：同一个 disp 矩形，clip 不同
        if let Some(tex) = &self.a.tex {
            let painter = ui.painter();
            let clip = egui::Rect::from_min_max(
                egui::pos2(rect.min.x, rect.min.y),
                egui::pos2(split_x, rect.max.y),
            );
            painter.with_clip_rect(clip)
                .image(tex.id(), disp, uv_full, egui::Color32::WHITE);
        }
        if let Some(tex) = &self.b.tex {
            let painter = ui.painter();
            let clip = egui::Rect::from_min_max(
                egui::pos2(split_x, rect.min.y),
                egui::pos2(rect.max.x, rect.max.y),
            );
            painter.with_clip_rect(clip)
                .image(tex.id(), disp, uv_full, egui::Color32::WHITE);
        }

        // 标签：左上角 A，右上角 B（都在 rect 内）
        let p = ui.painter();
        p.text(rect.min + egui::vec2(10.0, 8.0), egui::Align2::LEFT_TOP,
            "A", egui::FontId::proportional(18.0), egui::Color32::YELLOW);
        let b_label = egui::pos2(rect.max.x - 10.0, rect.min.y + 8.0);
        p.text(b_label, egui::Align2::RIGHT_TOP,
            "B", egui::FontId::proportional(18.0), egui::Color32::CYAN);

        // 分割线 + 拖动手柄
        p.line_segment(
            [egui::pos2(split_x, rect.min.y), egui::pos2(split_x, rect.max.y)],
            egui::Stroke::new(2.0_f32, egui::Color32::WHITE),
        );
        let handle = egui::pos2(split_x, rect.center().y);
        p.circle_filled(handle, 11.0, egui::Color32::from_gray(230));
        p.text(handle, egui::Align2::CENTER_CENTER, "⇔",
            egui::FontId::proportional(13.0), egui::Color32::BLACK);

        let resp = ui.interact(rect, ui.id().with("split_v2"), egui::Sense::click_and_drag());
        if (resp.dragged() || resp.clicked())
            && ui.input(|i| i.pointer.hover_pos().is_some())
        {
            if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                self.split = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
        }
        self.disp_rect = Some(disp);
    }

    /// 下半区：左边小地图，右边放大镜
    fn draw_bottom(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let gap = 8.0;
        let map_w = (rect.width() * 0.38).max(140.0);
        let map_r = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.min.x + map_w, rect.max.y),
        );
        let zoom_r = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + map_w + gap, rect.min.y),
            rect.max,
        );
        self.draw_minimap(ui, map_r);
        self.draw_zoom(ui, zoom_r);
    }

    /// 小地图：只显示 A 的缩略图 + 红色选区框
    fn draw_minimap(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let p = ui.painter();
        p.rect_filled(rect, 2.0, egui::Color32::from_gray(24));
        let Some(tex) = &self.a.tex else {
            p.text(rect.center(), egui::Align2::CENTER_CENTER,
                "无画面", egui::FontId::default(), egui::Color32::GRAY);
            return;
        };
        let [tw, th] = tex.size();
        let ar = tw as f32 / th.max(1) as f32;
        let (w, h) = if ar > rect.width() / rect.height().max(1.0) {
            (rect.width() - 8.0, (rect.width() - 8.0) / ar)
        } else {
            ((rect.height() - 8.0) * ar, rect.height() - 8.0)
        };
        let img = egui::Rect::from_center_size(rect.center(), egui::vec2(w, h));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        p.image(tex.id(), img, uv, egui::Color32::WHITE);

        // 选区框
        let sel = egui::Rect::from_min_max(
            egui::pos2(img.min.x + img.width() * self.crop_x,
                       img.min.y + img.height() * self.crop_y),
            egui::pos2(img.min.x + img.width() * (self.crop_x + self.crop_w),
                       img.min.y + img.height() * (self.crop_y + self.crop_h)),
        );
        p.rect_stroke(sel, 0.0, egui::Stroke::new(2.0_f32, egui::Color32::RED),
            egui::StrokeKind::Inside);

        // 标题（画在矩形上方内侧，不挡画面）
        p.text(rect.min + egui::vec2(6.0, 4.0), egui::Align2::LEFT_TOP,
            "小地图 · 点击选择放大区域",
            egui::FontId::proportional(12.0), egui::Color32::GRAY);

        let resp = ui.interact(rect, ui.id().with("minimap_v2"), egui::Sense::click_and_drag());
        if resp.dragged() || resp.clicked() {
            if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                let nx = ((pos.x - img.min.x) / img.width()).clamp(0.0, 1.0);
                let ny = ((pos.y - img.min.y) / img.height()).clamp(0.0, 1.0);
                self.crop_x = (nx - self.crop_w / 2.0).clamp(0.0, 1.0 - self.crop_w);
                self.crop_y = (ny - self.crop_h / 2.0).clamp(0.0, 1.0 - self.crop_h);
            }
        }
    }

    /// 放大镜：A/B 同一选区并排对比，带与主画面联动的分割滑块
    fn draw_zoom(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let p = ui.painter();
        p.rect_filled(rect, 2.0, egui::Color32::from_gray(24));
        // 尺寸以 A 为准，A 未载入则用 B
        let (tw, th) = match (&self.a.tex, &self.b.tex) {
            (Some(x), _) => { let [w, h] = x.size(); (w, h) }
            (None, Some(y)) => { let [w, h] = y.size(); (w, h) }
            _ => return,
        };
        let crop_ar = (self.crop_w * tw as f32) / (self.crop_h * th.max(1) as f32).max(1.0);
        let box_ar = rect.width() / rect.height().max(1.0);
        let (w, h) = if crop_ar > box_ar {
            (rect.width() - 8.0, (rect.width() - 8.0) / crop_ar)
        } else {
            ((rect.height() - 8.0) * crop_ar, rect.height() - 8.0)
        };
        let r = egui::Rect::from_center_size(rect.center(), egui::vec2(w, h));
        let uv = egui::Rect::from_min_max(
            egui::pos2(self.crop_x, self.crop_y),
            egui::pos2(self.crop_x + self.crop_w, self.crop_y + self.crop_h),
        );
        // 放大镜分割线独立于主画面：放大区域的对比焦点通常和整体不同
        let split_x = r.min.x + r.width() * self.zoom_split;

        // 同一显示矩形、同一 UV，只靠 clip 分割 —— 与主画面同一套 letterbox 逻辑
        if let Some(tex) = &self.a.tex {
            let clip = egui::Rect::from_min_max(
                egui::pos2(r.min.x, r.min.y), egui::pos2(split_x, r.max.y));
            p.with_clip_rect(clip).image(tex.id(), r, uv, egui::Color32::WHITE);
        }
        if let Some(tex) = &self.b.tex {
            let clip = egui::Rect::from_min_max(
                egui::pos2(split_x, r.min.y), egui::pos2(r.max.x, r.max.y));
            p.with_clip_rect(clip).image(tex.id(), r, uv, egui::Color32::WHITE);
        }

        // 分割线 + 手柄：使用独立的 zoom_split，不影响主画面
        p.line_segment(
            [egui::pos2(split_x, r.min.y), egui::pos2(split_x, r.max.y)],
            egui::Stroke::new(2.0_f32, egui::Color32::WHITE),
        );
        let handle = egui::pos2(split_x, r.center().y);
        p.circle_filled(handle, 8.0, egui::Color32::from_gray(230));
        p.text(handle, egui::Align2::CENTER_CENTER, "⇔",
            egui::FontId::proportional(11.0), egui::Color32::BLACK);

        p.text(rect.min + egui::vec2(6.0, 4.0), egui::Align2::LEFT_TOP,
            format!("放大镜 {:.0}x · 拖分割线对比 A/B", self.zoom),
            egui::FontId::proportional(12.0), egui::Color32::GRAY);

        let resp = ui.interact(r, ui.id().with("zoom_split"), egui::Sense::click_and_drag());
        if (resp.dragged() || resp.clicked())
            && ui.input(|i| i.pointer.hover_pos().is_some())
        {
            if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                self.zoom_split = ((pos.x - r.min.x) / r.width()).clamp(0.0, 1.0);
            }
        }
        if resp.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn); }
    }
}


#[cfg(test)]
mod geom_tests {
    use eframe::egui;

    /// 验证 letterbox 显示矩形：竖屏视频放进宽屏容器，宽度应小于容器、高度填满，且居中。
    #[test]
    fn letterbox_vertical_video() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 500.0));
        let tw = 1080usize;
        let th = 1920usize;
        let img_ar = tw as f32 / (th as f32).max(1.0);
        let box_ar = rect.width() / rect.height().max(1.0);
        let (dw, dh) = if img_ar > box_ar {
            (rect.width(), rect.width() / img_ar)
        } else {
            (rect.height() * img_ar, rect.height())
        };
        assert!(dw < rect.width(), "竖屏不该填满宽度: {dw}");
        assert!((dh - rect.height()).abs() < 0.01, "高度应填满: {dh}");
        let disp = egui::Rect::from_center_size(rect.center(), egui::vec2(dw, dh));
        assert!((disp.center().x - rect.center().x).abs() < 0.01, "应水平居中");
        assert!((disp.min.y - rect.min.y).abs() < 0.01, "应垂直贴边");
    }

    /// 验证 clip 分割：split=0.3 时分割线在 30% 处，左 clip 右边界 == 右 clip 左边界。
    #[test]
    fn split_clips_align() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(1000.0, 500.0));
        let split = 0.3f32;
        let split_x = rect.min.x + rect.width() * split;
        assert!((split_x - 310.0).abs() < 0.01, "分割线位置错误: {split_x}");
        let left_clip = egui::Rect::from_min_max(
            egui::pos2(rect.min.x, rect.min.y), egui::pos2(split_x, rect.max.y));
        let right_clip = egui::Rect::from_min_max(
            egui::pos2(split_x, rect.min.y), egui::pos2(rect.max.x, rect.max.y));
        assert!((left_clip.max.x - right_clip.min.x).abs() < 0.01, "clip 有缝隙/重叠");
        assert!((left_clip.width() + right_clip.width() - rect.width()).abs() < 0.01,
            "clip 总宽应等于容器宽");
    }
}
