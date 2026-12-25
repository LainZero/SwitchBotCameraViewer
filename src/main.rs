#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod decoder;
mod onvif;
mod stream;
mod switchbot;

use config::Config;
use onvif::{Direction, Ptz};
use eframe::egui::{
    self, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Key, Pos2, Rect, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use stream::{Shared, Stream};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

const MAX_ZOOM: f32 = 8.0;

fn main() -> eframe::Result {
    mark_running();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon_window.png"))
        .expect("埋め込みアイコンが不正です");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(concat!("SwitchBot Camera Viewer v", env!("CARGO_PKG_VERSION")))
            .with_inner_size([1280.0, 800.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "SwitchBot Camera Viewer",
        options,
        Box::new(|cc| {
            install_japanese_font(&cc.egui_ctx);
            Ok(Box::new(App::new(cc.egui_ctx.clone())))
        }),
    )
}

/// 起動中であることをインストーラーに知らせる名前付きミューテックスを作る。
/// 名前は installer/setup.iss の AppMutex と合わせること。
fn mark_running() {
    // ハンドルは閉じず、プロセスの終了時に OS に解放させる
    let _ = unsafe { CreateMutexW(None, false, w!("SwitchBotCameraViewer_Running")) };
}

/// Windows 標準の日本語フォントをフォールバックとして登録する。
fn install_japanese_font(ctx: &egui::Context) {
    let candidates = [r"C:\Windows\Fonts\YuGothM.ttc", r"C:\Windows\Fonts\meiryo.ttc", r"C:\Windows\Fonts\msgothic.ttc"];
    let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else { return };
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("jp".into(), Arc::new(FontData::from_owned(bytes)));
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("jp".into());
    }
    ctx.set_fonts(fonts);
}

type InfoResult = Option<Result<(String, String), String>>;

struct App {
    ctx: egui::Context,
    cfg: Config,
    port_text: String,
    shared: Arc<Shared>,
    stream: Option<Stream>,
    texture: Option<TextureHandle>,
    /// デジタルズーム倍率 (1.0 = 全体)
    zoom: f32,
    /// 表示中心 (画像座標 0..1)
    center: Pos2,
    night: bool,
    brightness: i32,
    info: Arc<Mutex<InfoResult>>,
    info_busy: bool,
    /// ウィンドウの高さを映像に合わせ済みの解像度
    fitted: Option<[usize; 2]>,
    message: String,
    onvif_port_text: String,
    /// カメラ本体のパン・チルト (ONVIF)
    ptz: Ptz,
    /// パン・チルト速度 0.1..1.0
    ptz_speed: f32,
    /// 送信済みの移動方向 (None = 停止中)
    ptz_moving: Option<Direction>,
    /// キーボードで指示されている移動方向
    key_dir: Direction,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let cfg = Config::load();
        let ptz = Ptz::new(&cfg.host, cfg.onvif_port);
        let onvif_port_text = cfg.onvif_port.to_string();
        let mut app = Self {
            ctx,
            port_text: cfg.port.to_string(),
            cfg,
            shared: Arc::new(Shared::default()),
            stream: None,
            texture: None,
            zoom: 1.0,
            center: pos2(0.5, 0.5),
            night: false,
            brightness: 0,
            info: Default::default(),
            info_busy: false,
            fitted: None,
            message: String::new(),
            onvif_port_text,
            ptz,
            ptz_speed: 0.5,
            ptz_moving: None,
            key_dir: Direction { right: 0.0, up: 0.0 },
        };
        app.connect();
        app
    }

    fn connect(&mut self) {
        self.stream = None;
        self.stream = Some(Stream::start(self.cfg.clone(), self.shared.clone(), self.ctx.clone()));
    }

    fn disconnect(&mut self) {
        self.stream = None;
    }

    // ---------- ズーム (映像の切り出し) ----------

    fn view_size(&self) -> f32 {
        1.0 / self.zoom
    }

    fn clamp_view(&mut self) {
        self.zoom = self.zoom.clamp(1.0, MAX_ZOOM);
        let half = self.view_size() / 2.0;
        self.center.x = self.center.x.clamp(half, 1.0 - half);
        self.center.y = self.center.y.clamp(half, 1.0 - half);
    }

    fn uv(&self) -> Rect {
        Rect::from_center_size(self.center, Vec2::splat(self.view_size()))
    }

    /// ズーム中の表示範囲を、表示範囲の幅を単位として移動する。
    fn pan(&mut self, d: Vec2) {
        self.center += d * self.view_size();
        self.clamp_view();
    }

    /// `anchor` (表示範囲内の相対位置 0..1) を固定したままズームする。
    fn zoom_to(&mut self, zoom: f32, anchor: Vec2) {
        let uv = self.uv();
        let p = uv.min + anchor * uv.size();
        self.zoom = zoom.clamp(1.0, MAX_ZOOM);
        self.center = p + (Vec2::splat(0.5) - anchor) * self.view_size();
        self.clamp_view();
    }

    fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.center = pos2(0.5, 0.5);
    }

    fn set_night(&mut self, on: bool) {
        self.night = on;
        self.shared.night.store(on, Ordering::Relaxed);
    }

    /// ボタン・キーの状態から移動方向を決め、変化したときだけ命令を送る。
    /// ウィンドウが非アクティブになったら必ず止める。
    fn update_ptz(&mut self, ctx: &egui::Context, btn: Direction) {
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        let d = Direction {
            right: (btn.right + self.key_dir.right).clamp(-1.0, 1.0),
            up: (btn.up + self.key_dir.up).clamp(-1.0, 1.0),
        };
        let want = (focused && (d.right != 0.0 || d.up != 0.0)).then_some(d);
        if want != self.ptz_moving {
            match want {
                Some(d) => self.ptz.start(d, self.ptz_speed),
                None => self.ptz.stop(),
            }
            self.ptz_moving = want;
        }
    }

    // ---------- 毎フレーム処理 ----------

    fn pull_frame(&mut self) {
        if let Some(img) = self.shared.frame.lock().unwrap().take() {
            match &mut self.texture {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.texture = Some(self.ctx.load_texture("video", img, TextureOptions::LINEAR)),
            }
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        self.key_dir = Direction { right: 0.0, up: 0.0 };
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        // 矢印/WASD: カメラ本体のパン・チルト (押している間だけ動く)
        ctx.input(|i| {
            let d = &mut self.key_dir;
            if i.key_down(Key::ArrowLeft) || i.key_down(Key::A) { d.right -= 1.0; }
            if i.key_down(Key::ArrowRight) || i.key_down(Key::D) { d.right += 1.0; }
            if i.key_down(Key::ArrowUp) || i.key_down(Key::W) { d.up += 1.0; }
            if i.key_down(Key::ArrowDown) || i.key_down(Key::S) { d.up -= 1.0; }
        });
        let (zin, zout, night, home) = ctx.input(|i| {
            (
                i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) || i.key_pressed(Key::PageUp),
                i.key_pressed(Key::Minus) || i.key_pressed(Key::PageDown),
                i.key_pressed(Key::N),
                i.key_pressed(Key::Home) || i.key_pressed(Key::H),
            )
        });
        if zin { self.zoom_to(self.zoom * 1.25, Vec2::splat(0.5)); }
        if zout { self.zoom_to(self.zoom / 1.25, Vec2::splat(0.5)); }
        if night { self.set_night(!self.night); }
        if home { self.reset_view(); }
    }

    // ---------- UI ----------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let connected = self.shared.connected.load(Ordering::Relaxed);
            let (col, label) = if connected { (Color32::from_rgb(60, 200, 90), "接続中") } else { (Color32::GRAY, "未接続") };
            ui.colored_label(col, format!("● {label}"));
            if self.stream.is_some() {
                if ui.button("切断").clicked() { self.disconnect(); }
            } else if ui.button("接続").clicked() {
                self.connect();
            }
            ui.separator();
            if let Some(t) = &self.texture {
                let [w, h] = t.resolution();
                ui.label(format!("{w}×{h}"));
            }
            ui.label(format!("{:.1} fps", *self.shared.fps.lock().unwrap()));
            if ui.button("映像に合わせる").on_hover_text("ウィンドウの高さを映像の縦横比に合わせます").clicked() {
                self.fitted = None;
            }
            ui.separator();
            ui.label(self.shared.status.lock().unwrap().clone());
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("パン・チルト・ズーム");
            ui.add_space(4.0);
            let btn = vec2(48.0, 36.0);
            let mut btn_dir = Direction { right: 0.0, up: 0.0 };
            let mut reset = false;
            egui::Grid::new("ptz").spacing([4.0, 4.0]).show(ui, |ui| {
                // 押している間だけカメラ本体が動く
                let mut hold = |ui: &mut egui::Ui, text: &str, right: f32, up: f32| {
                    let r = ui.add_sized(btn, egui::Button::new(text));
                    if r.is_pointer_button_down_on() {
                        btn_dir.right += right;
                        btn_dir.up += up;
                    }
                };
                ui.label("");
                hold(ui, "▲", 0.0, 1.0);
                ui.label("");
                ui.end_row();
                hold(ui, "◀", -1.0, 0.0);
                if ui.add_sized(btn, egui::Button::new("⌂")).on_hover_text("ズームを全体表示に戻す").clicked() {
                    reset = true;
                }
                hold(ui, "▶", 1.0, 0.0);
                ui.end_row();
                ui.label("");
                hold(ui, "▼", 0.0, -1.0);
                ui.label("");
                ui.end_row();
            });
            if reset {
                self.reset_view();
            }
            self.update_ptz(ui.ctx(), btn_dir);
            ui.add(egui::Slider::new(&mut self.ptz_speed, 0.1..=1.0).fixed_decimals(1).text("速度"));
            let err = self.ptz.error.lock().unwrap().clone();
            if !err.is_empty() {
                ui.colored_label(Color32::LIGHT_RED, err);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(" − ").clicked() { self.zoom_to(self.zoom / 1.25, Vec2::splat(0.5)); }
                let mut z = self.zoom;
                if ui.add(egui::Slider::new(&mut z, 1.0..=MAX_ZOOM).logarithmic(true).fixed_decimals(1).text("倍")).changed() {
                    self.zoom_to(z, Vec2::splat(0.5));
                }
                if ui.button(" ＋ ").clicked() { self.zoom_to(self.zoom * 1.25, Vec2::splat(0.5)); }
            });
            ui.small("ボタン長押しでカメラが動きます / ホイールでズーム / ズーム中は映像ドラッグで移動 / ダブルクリックでリセット");
            ui.small("キー: 矢印/WASD パン・チルト, +/− または PgUp/PgDn ズーム, H リセット, N 暗視補正");

            ui.separator();
            ui.heading("暗視補正");
            let mut night = self.night;
            let label = if night { "暗視補正 ON" } else { "暗視補正 OFF" };
            if ui.toggle_value(&mut night, label).changed() {
                self.set_night(night);
            }
            ui.small("映像の自動ゲイン＋モノクロ化で暗部を強調します (カメラ本体の赤外線は切り替わりません)");
            ui.add_space(4.0);
            if ui.add(egui::Slider::new(&mut self.brightness, -100..=100).text("明るさ")).changed() {
                self.shared.brightness.store(self.brightness, Ordering::Relaxed);
            }

            ui.separator();
            egui::CollapsingHeader::new("接続設定").default_open(false).show(ui, |ui| self.settings(ui));
            egui::CollapsingHeader::new("SwitchBot クラウド").default_open(false).show(ui, |ui| self.cloud(ui));
        });
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("cfg").num_columns(2).show(ui, |ui| {
            ui.label("IP アドレス");
            ui.text_edit_singleline(&mut self.cfg.host);
            ui.end_row();
            ui.label("ポート");
            ui.text_edit_singleline(&mut self.port_text);
            ui.end_row();
            ui.label("ONVIF ポート");
            ui.text_edit_singleline(&mut self.onvif_port_text);
            ui.end_row();
            ui.label("ストリーム");
            ui.text_edit_singleline(&mut self.cfg.stream);
            ui.end_row();
            ui.label("ユーザー");
            ui.text_edit_singleline(&mut self.cfg.username);
            ui.end_row();
            ui.label("パスワード");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.password).password(true));
            ui.end_row();
            ui.label("API トークン");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.token).password(true));
            ui.end_row();
            ui.label("デバイス ID");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.device_id).hint_text("空なら自動"));
            ui.end_row();
        });
        if ui.button("保存して再接続").clicked() {
            match (self.port_text.trim().parse(), self.onvif_port_text.trim().parse()) {
                (Ok(p), Ok(op)) => {
                    self.cfg.port = p;
                    self.cfg.onvif_port = op;
                    self.ptz = Ptz::new(&self.cfg.host, op);
                    self.ptz_moving = None;
                    self.message = match self.cfg.save() {
                        Ok(path) => format!("保存しました: {}", path.display()),
                        Err(e) => format!("保存に失敗: {e:#}"),
                    };
                    self.connect();
                }
                _ => self.message = "ポート番号が不正です".into(),
            }
        }
        if !self.message.is_empty() {
            ui.small(&self.message);
        }
    }

    fn cloud(&mut self, ui: &mut egui::Ui) {
        if self.info_busy {
            if let Some(r) = self.info.lock().unwrap().as_ref() {
                self.info_busy = false;
                if let Ok((_, id)) = r {
                    self.cfg.device_id = id.clone();
                }
            }
        }
        ui.add_enabled_ui(!self.info_busy, |ui| {
            if ui.button("カメラ情報を取得").clicked() {
                self.info_busy = true;
                *self.info.lock().unwrap() = None;
                let (token, id, info, ctx) = (self.cfg.token.clone(), self.cfg.device_id.clone(), self.info.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let r = switchbot::camera_info(&token, &id).map_err(|e| format!("{e:#}"));
                    *info.lock().unwrap() = Some(r);
                    ctx.request_repaint();
                });
            }
        });
        match self.info.lock().unwrap().as_ref() {
            Some(Ok((text, _))) => { ui.label(text); }
            Some(Err(e)) => { ui.colored_label(Color32::LIGHT_RED, e); }
            None if self.info_busy => { ui.spinner(); }
            None => {}
        }
    }

    fn video(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, Color32::BLACK);

        let Some(tex) = self.texture.clone() else {
            painter.text(area.center(), Align2::CENTER_CENTER, self.shared.status.lock().unwrap().clone(), FontId::proportional(18.0), Color32::GRAY);
            return;
        };
        let size = tex.resolution_vec2();
        let scale = (area.width() / size.x).min(area.height() / size.y);
        let rect = Rect::from_center_size(area.center(), size * scale);

        // 映像の上下に黒帯が出ないよう、ウィンドウの高さを映像の縦横比に合わせる
        // (初回フレーム受信時と解像度変更時、または「映像に合わせる」ボタン押下時)
        if self.fitted != Some(tex.resolution()) {
            self.fitted = Some(tex.resolution());
            let inner = ui.ctx().input(|i| i.viewport().inner_rect);
            if let Some(inner) = inner {
                let extra = area.width() * size.y / size.x - area.height();
                if extra.abs() > 1.0 {
                    let new = vec2(inner.width(), (inner.height() + extra).max(200.0));
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(new));
                }
            }
        }

        // 操作
        if resp.double_clicked() {
            self.reset_view();
        } else if resp.dragged() {
            let d = resp.drag_delta();
            self.pan(-vec2(d.x / rect.width(), d.y / rect.height()));
        }
        // ホイール: 生のイベントから 1 ノッチ = 1 段として扱う
        let (wheel, pointer) = ui.input(|i| {
            let steps: f32 = i
                .events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel { unit, delta, .. } => match unit {
                        egui::MouseWheelUnit::Line => delta.y,
                        egui::MouseWheelUnit::Point => delta.y / 50.0,
                        egui::MouseWheelUnit::Page => delta.y * 3.0,
                    },
                    _ => 0.0,
                })
                .sum();
            (steps, i.pointer.latest_pos())
        });
        if wheel != 0.0 {
            if let Some(p) = pointer.filter(|p| area.contains(*p)) {
                let anchor = ((p - rect.min) / rect.size()).clamp(Vec2::ZERO, Vec2::splat(1.0));
                self.zoom_to(self.zoom * 1.2f32.powf(wheel), anchor);
            }
        }

        painter.image(tex.id(), rect, self.uv(), Color32::WHITE);

        // 表示位置のミニマップ
        if self.zoom > 1.01 {
            let mw = (rect.width() * 0.2).clamp(120.0, 260.0);
            let mini = Rect::from_min_size(rect.right_bottom() - vec2(mw, mw * size.y / size.x) - vec2(12.0, 12.0), vec2(mw, mw * size.y / size.x));
            painter.image(tex.id(), mini, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::from_white_alpha(200));
            let uv = self.uv();
            let view = Rect::from_min_max(mini.min + uv.min.to_vec2() * mini.size(), mini.min + uv.max.to_vec2() * mini.size());
            painter.rect_stroke(mini, 0.0, Stroke::new(1.0, Color32::from_white_alpha(120)), StrokeKind::Outside);
            painter.rect_stroke(view, 0.0, Stroke::new(2.0, Color32::YELLOW), StrokeKind::Inside);
        }

        // 状態表示
        let mut badges = vec![format!("ズーム ×{:.1}", self.zoom)];
        if self.night {
            badges.push("暗視補正".into());
        }
        let text = badges.join("  |  ");
        let galley = painter.layout_no_wrap(text, FontId::proportional(14.0), Color32::WHITE);
        // カメラの時刻表示 (左上) と重ならないよう右上に置く
        let pos = rect.right_top() + vec2(-10.0 - galley.size().x, 10.0);
        painter.rect_filled(Rect::from_min_size(pos, galley.size()).expand(5.0), 4.0, Color32::from_black_alpha(150));
        painter.galley(pos, galley, Color32::WHITE);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pull_frame();
        self.keyboard(&ctx);
        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::right("side").default_size(280.0).show(ui, |ui| self.side_panel(ui));
        egui::CentralPanel::default().show(ui, |ui| self.video(ui));
    }
}
