mod engine;
mod platform;
mod stream;

use eframe::egui::{self, Color32, RichText, Vec2};
use engine::Engine;
use platform::Options;
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};
use stream::{OutputStatus, Quality, BACKUP, PREVIEW, PRIMARY};

const SERVICE: &str = "local.oblazes.studio";
const ACCOUNT: &str = "youtube-stream-key";
// Палитра: тёплый графит и костяной текст. Янтарь отмечает выбранное,
// красный зарезервирован за эфиром, зелёный и красный нужны только метрам.
const ACCENT: Color32 = Color32::from_rgb(242, 179, 61);
const LIVE: Color32 = Color32::from_rgb(255, 75, 51);
const OK: Color32 = Color32::from_rgb(120, 190, 130);
const TEXT: Color32 = Color32::from_rgb(233, 228, 216);
const DIM: Color32 = Color32::from_rgb(138, 132, 122);
const LINE: Color32 = Color32::from_rgb(52, 49, 43);
const LED_OFF: Color32 = Color32::from_rgb(40, 38, 34);
const PANEL: Color32 = Color32::from_rgb(27, 26, 23);
const SURFACE: Color32 = Color32::from_rgb(36, 34, 30);
const SURFACE_HI: Color32 = Color32::from_rgb(48, 45, 38);
const BACKGROUND: Color32 = Color32::from_rgb(20, 19, 17);
const WARN: Color32 = Color32::from_rgb(240, 138, 106);
const SCENES: [&str; 3] = ["Экран + вебка", "Вебка", "Пауза"];

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    quality: Quality,
    backup: bool,
    fade: bool,
    corner: usize,
    display: String,
    window_mode: bool,
    camera: String,
    mic: String,
    apps: [String; 3],
    volume: [f32; 5],
    muted: [bool; 5],
    remember: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: Quality::default(),
            backup: false,
            fade: true,
            corner: 3,
            display: String::new(),
            window_mode: false,
            camera: String::new(),
            mic: "default".into(),
            apps: Default::default(),
            volume: [1.0; 5],
            muted: [false; 5],
            remember: false,
        }
    }
}

fn load_settings(file: &Path) -> Settings {
    let read = |path: &Path| {
        std::fs::read(path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Settings>(&data).ok())
    };
    let mut settings = if file.exists() {
        read(file).unwrap_or_default()
    } else {
        let mut legacy = file
            .parent()
            .and_then(Path::parent)
            .and_then(|root| read(&root.join("Kadr/settings.json")))
            .unwrap_or_default();
        legacy.remember = false;
        legacy
    };
    settings.corner = settings.corner.min(3);
    for value in &mut settings.volume {
        *value = value.clamp(0.0, 1.0);
    }
    for slot in 1..settings.apps.len() {
        if settings.apps[..slot].contains(&settings.apps[slot]) {
            settings.apps[slot].clear();
        }
    }
    settings
}

fn save_settings(file: &Path, settings: &Settings) -> std::io::Result<()> {
    let temp = file.with_extension("tmp");
    let data = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
    std::fs::write(&temp, data)?;
    std::fs::rename(temp, file)
}

fn output_error(code: i32) -> &'static str {
    match code {
        stream::CONNECTION_TIMEOUT => "YouTube не ответил вовремя. Проверь подключение к сети.",
        -1 => "YouTube не принял RTMPS-адрес. Выбери другой сервер.",
        -2 => "Не удалось подключиться к YouTube. Проверь сеть или попробуй резервный сервер.",
        -3 => "YouTube отклонил трансляцию. Проверь ключ и настройки эфира в YouTube Studio.",
        -5 => "Связь с YouTube потеряна. Попытки переподключения закончились.",
        -8 => "Ошибка кодирования. Попробуй другое качество потока.",
        _ => "Отправка остановилась с ошибкой. Проверь сеть, выбранное качество и настройки эфира.",
    }
}

struct Studio {
    engine: Engine,
    settings_file: PathBuf,
    settings: Settings,
    key: String,
    scene: usize,
    screen: bool,
    camera: bool,
    microphone: bool,
    audio_mode: usize,
    window: String,
    displays: Options,
    windows: Options,
    cameras: Options,
    microphones: Options,
    apps: Options,
    texture: Option<egui::TextureHandle>,
    message: String,
    permission_link: Option<&'static str>,
    av_tx: Sender<(bool, bool)>,
    av_rx: Receiver<(bool, bool)>,
    connecting: OutputStatus,
    started: Option<Instant>,
    close_prompt: bool,
    allow_close: bool,
}

fn caps(text: &str) -> RichText {
    RichText::new(text.to_uppercase())
        .monospace()
        .size(11.0)
        .color(DIM)
}

fn text_section(ui: &mut egui::Ui, number: &str, text: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(number).monospace().size(11.0).color(ACCENT));
        ui.label(caps(text));
    });
    let rect = ui.available_rect_before_wrap();
    ui.painter().line_segment(
        [rect.left_top(), rect.right_top()],
        egui::Stroke::new(1.0, LINE),
    );
    ui.add_space(6.0);
}

fn scene_row(ui: &mut egui::Ui, idx: usize, name: &str, active: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if active {
        SURFACE_HI
    } else if response.hovered() {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2, fill);
    if active {
        painter.rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())),
            0,
            ACCENT,
        );
    }
    painter.text(
        egui::pos2(rect.left() + 15.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        idx + 1,
        egui::FontId::monospace(12.0),
        if active { ACCENT } else { DIM },
    );
    painter.text(
        egui::pos2(rect.left() + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        name,
        egui::FontId::proportional(14.5),
        if active { TEXT } else { Color32::from_rgb(190, 184, 172) },
    );
    response.clicked()
}

fn led_meter(ui: &mut egui::Ui, level: f32) {
    const SEGMENTS: usize = 24;
    const GAP: f32 = 2.0;
    let level = level.clamp(0.0, 1.0);
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), egui::Sense::hover());
    let width = (rect.width() - GAP * (SEGMENTS - 1) as f32) / SEGMENTS as f32;
    let painter = ui.painter();
    for idx in 0..SEGMENTS {
        let position = (idx + 1) as f32 / SEGMENTS as f32;
        let color = if position > level + 0.5 / SEGMENTS as f32 {
            LED_OFF
        } else if position > 0.9 {
            LIVE
        } else if position > 0.72 {
            ACCENT
        } else {
            OK
        };
        let x = rect.left() + idx as f32 * (width + GAP);
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, rect.height())),
            0,
            color,
        );
    }
}

fn apply_theme(ctx: &egui::Context) {
    use egui::{CornerRadius, FontId, Stroke, TextStyle};
    let mut style = (*ctx.style()).clone();
    let visuals = &mut style.visuals;
    *visuals = egui::Visuals::dark();
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(12, 11, 10);
    visuals.faint_bg_color = SURFACE;
    visuals.window_stroke = Stroke::new(1.0, LINE);
    visuals.window_corner_radius = CornerRadius::same(4);
    visuals.menu_corner_radius = CornerRadius::same(3);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = Color32::from_rgb(92, 69, 18);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    let radius = CornerRadius::same(2);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.noninteractive.corner_radius = radius;
    for (state, fill, edge) in [
        (&mut widgets.inactive, SURFACE, LINE),
        (&mut widgets.hovered, SURFACE_HI, DIM),
        (&mut widgets.active, SURFACE_HI, ACCENT),
        (&mut widgets.open, SURFACE_HI, LINE),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, edge);
        state.fg_stroke = Stroke::new(1.0, TEXT);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    widgets.inactive.bg_fill = LED_OFF;
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 26.0;
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(12.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.5));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(20.0));
    ctx.set_style(style);
}

fn picker(ui: &mut egui::Ui, id: &str, value: &mut String, choices: &Options) -> bool {
    let caption = choices
        .iter()
        .find(|item| item.0 == *value)
        .map_or("Выбрать…", |item| &item.1);
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(caption)
        .width((ui.available_width() - 7.0).max(90.0))
        .show_ui(ui, |ui| {
            for (value_id, label) in choices {
                changed |= ui
                    .selectable_value(value, value_id.clone(), label)
                    .changed();
            }
        });
    changed
}

fn refresh(ui: &mut egui::Ui) -> bool {
    ui.small_button("Обновить список").clicked()
}

impl Studio {
    fn new(ctx: &egui::Context, root: &Path, mut engine: Engine) -> Self {
        let settings_file = root.join("settings.json");
        let settings = load_settings(&settings_file);
        let key = if settings.remember {
            get_generic_password(SERVICE, ACCOUNT)
                .ok()
                .and_then(|data| String::from_utf8(data).ok())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let (av_tx, av_rx) = mpsc::channel();
        apply_theme(ctx);
        engine.set_scene(0, false);
        Self {
            engine,
            settings_file,
            settings,
            key,
            av_tx,
            av_rx,
            scene: 0,
            screen: false,
            camera: false,
            microphone: false,
            audio_mode: 0,
            window: String::new(),
            displays: platform::displays(),
            windows: Vec::new(),
            cameras: Vec::new(),
            microphones: Vec::new(),
            apps: Vec::new(),
            texture: None,
            message: String::new(),
            permission_link: None,
            connecting: OutputStatus::Idle,
            started: None,
            close_prompt: false,
            allow_close: false,
        }
    }

    fn error(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.permission_link = None;
    }

    fn screen_permission(&mut self) -> bool {
        if engine::screen_access(true) {
            return true;
        }
        self.error("Разреши oblazes запись экрана и системного аудио в настройках macOS, затем попробуй ещё раз.");
        self.permission_link = Some("Privacy_ScreenCapture");
        false
    }

    fn update_screen(&mut self) {
        if self.screen && !self.screen_permission() {
            self.screen = false;
            return;
        }
        if self.screen && self.settings.window_mode && self.window.is_empty() {
            self.windows = platform::windows();
            if self.windows.is_empty() {
                self.error("Открой окно приложения и обнови список.");
            }
            if let Err(err) = self
                .engine
                .set_video(0, false, json!({}), self.settings.corner)
            {
                self.error(err);
            }
            return;
        }
        let display = self
            .settings
            .display
            .parse::<u32>()
            .ok()
            .or_else(|| self.displays.first().and_then(|item| item.0.parse().ok()))
            .unwrap_or_default();
        let window = self.window.parse::<u32>().unwrap_or_default();
        if let Err(err) = self.engine.set_video(
            0,
            self.screen,
            json!({
                "type": usize::from(self.settings.window_mode), "display": display,
                "window": window, "show_cursor": true, "hide_obs": true, "show_empty_names": true
            }),
            self.settings.corner,
        ) {
            self.screen = false;
            self.error(err);
        }
    }

    fn update_camera(&mut self) {
        let settings =
            json!({"device": self.settings.camera, "enable_audio": false, "use_preset": true});
        if let Err(err) = self
            .engine
            .set_video(1, self.camera, settings, self.settings.corner)
        {
            self.camera = false;
            self.error(err);
        }
    }

    fn update_mic(&mut self) {
        let settings = self
            .microphone
            .then(|| json!({"device_id": self.settings.mic}));
        if let Err(err) = self.engine.set_audio(0, settings) {
            self.error(err);
        }
        self.engine
            .mix(0, self.settings.volume[0], self.settings.muted[0]);
    }

    fn update_app(&mut self, slot: usize) {
        let app = &self.settings.apps[slot];
        let settings = (self.audio_mode == 2 && !app.is_empty())
            .then(|| json!({"type": 1, "application": app}));
        let idx = slot + 2;
        if let Err(err) = self.engine.set_audio(idx, settings) {
            self.error(err);
        }
        self.engine
            .mix(idx, self.settings.volume[idx], self.settings.muted[idx]);
    }

    fn set_audio_mode(&mut self, mut mode: usize) {
        if mode > 0 && !self.screen_permission() {
            return;
        }
        for idx in 1..5 {
            if let Err(err) = self.engine.set_audio(idx, None) {
                self.error(err);
            }
        }
        if mode == 1 {
            if let Err(err) = self.engine.set_audio(1, Some(json!({"type": 0}))) {
                self.error(err);
                mode = 0;
            }
            self.engine
                .mix(1, self.settings.volume[1], self.settings.muted[1]);
        }
        self.audio_mode = mode;
        if mode == 2 {
            self.apps = platform::applications();
            for slot in 0..3 {
                self.update_app(slot);
            }
        }
    }

    fn update_permissions(&mut self) {
        while let Ok((camera, allowed)) = self.av_rx.try_recv() {
            if !allowed {
                if camera {
                    self.error("Разреши oblazes доступ к камере в настройках macOS.");
                    self.permission_link = Some("Privacy_Camera");
                } else {
                    self.error("Разреши oblazes доступ к микрофону в настройках macOS.");
                    self.permission_link = Some("Privacy_Microphone");
                }
            } else if camera {
                self.cameras = platform::cameras();
                if !self
                    .cameras
                    .iter()
                    .any(|item| item.0 == self.settings.camera)
                {
                    self.settings.camera = self
                        .cameras
                        .first()
                        .map_or_else(String::new, |item| item.0.clone());
                }
                if self.settings.camera.is_empty() {
                    self.error("Камера не найдена. Подключи её и попробуй ещё раз.");
                } else {
                    self.camera = true;
                    self.update_camera();
                }
            } else {
                self.microphones = self.engine.microphones();
                if !self
                    .microphones
                    .iter()
                    .any(|item| item.0 == self.settings.mic)
                {
                    self.settings.mic = "default".into();
                }
                self.microphone = true;
                self.update_mic();
            }
        }
    }

    fn choose_scene(&mut self, idx: usize) {
        if self.scene != idx {
            self.scene = idx;
            self.engine.set_scene(idx, self.settings.fade);
        }
    }

    fn persist(&mut self) {
        if let Err(err) = save_settings(&self.settings_file, &self.settings) {
            self.error(format!("Не удалось сохранить настройки. {err}"));
        }
    }

    fn start(&mut self) {
        let Some(key) = stream::valid_key(&self.key) else {
            self.error("Вставь ключ трансляции из YouTube Studio.");
            return;
        };
        let server = if self.settings.backup {
            BACKUP
        } else {
            PRIMARY
        };
        if let Err(err) = self.engine.start(server, key, self.settings.quality) {
            self.error(err);
            return;
        }
        let keychain_result = if self.settings.remember {
            set_generic_password(SERVICE, ACCOUNT, key.as_bytes())
        } else {
            delete_generic_password(SERVICE, ACCOUNT)
        };
        self.message.clear();
        self.permission_link = None;
        if let Err(err) = keychain_result {
            if err.code() != -25300 || self.settings.remember {
                self.error("Не удалось обновить ключ в Связке ключей.");
            }
        }
        self.connecting = OutputStatus::Connecting;
        self.started = None;
    }

    fn scene_panel(&mut self, ui: &mut egui::Ui) {
        text_section(ui, "01", "Сцены");
        let mut chosen = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (idx, name) in SCENES.iter().enumerate() {
                if scene_row(ui, idx, name, idx == self.scene) {
                    chosen = Some(idx);
                }
            }
        });
        if let Some(idx) = chosen {
            self.choose_scene(idx);
        }
        ui.horizontal(|ui| {
            ui.label(caps("Переход"));
            ui.selectable_value(&mut self.settings.fade, false, "Смена");
            ui.selectable_value(&mut self.settings.fade, true, "Плавно");
        });
        ui.add_space(10.0);

        text_section(ui, "02", "Видео");
        if ui
            .checkbox(&mut self.screen, "Демонстрация экрана")
            .changed()
        {
            if self.screen {
                self.displays = platform::displays();
                if !self
                    .displays
                    .iter()
                    .any(|item| item.0 == self.settings.display)
                {
                    self.settings.display = self
                        .displays
                        .first()
                        .map_or_else(String::new, |item| item.0.clone());
                }
            }
            self.update_screen();
        }
        if self.screen {
            ui.horizontal(|ui| {
                if ui
                    .selectable_value(&mut self.settings.window_mode, false, "Монитор")
                    .changed()
                {
                    self.update_screen();
                }
                if ui
                    .selectable_value(&mut self.settings.window_mode, true, "Окно")
                    .changed()
                {
                    self.windows = platform::windows();
                    self.window.clear();
                    self.update_screen();
                }
            });
            if self.settings.window_mode {
                if refresh(ui) {
                    self.windows = platform::windows();
                }
                if picker(ui, "window", &mut self.window, &self.windows) {
                    self.update_screen();
                }
            } else if picker(ui, "display", &mut self.settings.display, &self.displays) {
                self.update_screen();
            }
        }
        let mut camera = self.camera;
        if ui.checkbox(&mut camera, "Вебкамера").changed() {
            if camera {
                platform::request_av_permission(true, self.av_tx.clone());
            } else {
                self.camera = false;
                self.update_camera();
            }
        }
        if self.camera {
            if picker(ui, "camera", &mut self.settings.camera, &self.cameras) {
                self.update_camera();
            }
            let corners = [
                "Слева сверху",
                "Справа сверху",
                "Слева снизу",
                "Справа снизу",
            ];
            egui::ComboBox::from_id_salt("corner")
                .selected_text(corners[self.settings.corner.min(3)])
                .show_ui(ui, |ui| {
                    for (idx, corner) in corners.iter().enumerate() {
                        if ui
                            .selectable_value(&mut self.settings.corner, idx, *corner)
                            .changed()
                        {
                            self.engine.set_corner(idx);
                        }
                    }
                });
        }
    }

    fn meter(&mut self, ui: &mut egui::Ui, idx: usize) {
        let level = self.engine.meter(idx);
        let muted = self.settings.muted[idx];
        led_meter(ui, if muted { 0.0 } else { level });
        ui.horizontal(|ui| {
            let response = ui.add_sized(
                [(ui.available_width() - 62.0).max(60.0), 20.0],
                egui::Slider::new(&mut self.settings.volume[idx], 0.0..=1.0).show_value(false),
            );
            if response.changed() {
                self.engine
                    .mix(idx, self.settings.volume[idx], self.settings.muted[idx]);
            }
            response.on_hover_text(format!(
                "Громкость {}%",
                (self.settings.volume[idx] * 100.0).round()
            ));
            let (fill, ink) = if muted {
                (LIVE, Color32::WHITE)
            } else {
                (SURFACE, DIM)
            };
            let button = egui::Button::new(RichText::new("MUTE").monospace().size(11.0).color(ink))
                .fill(fill);
            if ui
                .add_sized([54.0, 22.0], button)
                .on_hover_text(if muted { "Включить звук" } else { "Заглушить" })
                .clicked()
            {
                self.settings.muted[idx] = !self.settings.muted[idx];
                self.engine
                    .mix(idx, self.settings.volume[idx], self.settings.muted[idx]);
            }
        });
        ui.add_space(6.0);
    }

    fn audio_panel(&mut self, ui: &mut egui::Ui) {
        text_section(ui, "03", "Микшер");
        let mut mic = self.microphone;
        if ui.checkbox(&mut mic, "Микрофон").changed() {
            if mic {
                platform::request_av_permission(false, self.av_tx.clone());
            } else {
                self.microphone = false;
                self.update_mic();
            }
        }
        if self.microphone {
            if picker(ui, "mic", &mut self.settings.mic, &self.microphones) {
                self.update_mic();
            }
            self.meter(ui, 0);
        }
        ui.label(caps("Звук компьютера"));
        let modes = ["Выключен", "Весь звук Mac", "Приложения"];
        egui::ComboBox::from_id_salt("audio_mode")
            .selected_text(modes[self.audio_mode])
            .show_ui(ui, |ui| {
                for (mode, name) in modes.iter().enumerate() {
                    if ui
                        .selectable_label(mode == self.audio_mode, *name)
                        .clicked()
                        && mode != self.audio_mode
                    {
                        self.set_audio_mode(mode);
                    }
                }
            });
        if self.audio_mode == 1 {
            self.meter(ui, 1);
        }
        if self.audio_mode == 2 {
            if refresh(ui) {
                self.apps = platform::applications();
            }
            for slot in 0..3 {
                ui.label(RichText::new(format!("Приложение {}", slot + 1)).color(DIM));
                let mut choices = vec![(String::new(), "Выключено".into())];
                choices.extend(
                    self.apps
                        .iter()
                        .filter(|app| {
                            !self
                                .settings
                                .apps
                                .iter()
                                .enumerate()
                                .any(|(idx, id)| idx != slot && id == &app.0)
                        })
                        .cloned(),
                );
                if picker(
                    ui,
                    &format!("app{slot}"),
                    &mut self.settings.apps[slot],
                    &choices,
                ) {
                    self.update_app(slot);
                }
                if !self.settings.apps[slot].is_empty() {
                    self.meter(ui, slot + 2);
                }
            }
        }
    }

    fn timecode(&self) -> String {
        let secs = self.started.map_or(0, |at| at.elapsed().as_secs());
        format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        if let Ok(mut frame) = self.engine.preview.try_lock() {
            if frame.ready {
                let image = egui::ColorImage::from_rgba_unmultiplied(PREVIEW, &frame.pixels);
                if let Some(texture) = self.texture.as_mut() {
                    texture.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.texture = Some(ui.ctx().load_texture(
                        "program",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                frame.ready = false;
            }
        }

        let live = matches!(self.connecting, OutputStatus::Sending { .. });
        let width = ui.available_width();
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(width, width * 9.0 / 16.0), egui::Sense::hover());
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 2, Color32::from_rgb(10, 9, 8));
        if let Some(texture) = &self.texture {
            painter.image(
                texture.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let has_screen = self.scene == 0 && self.screen && self.engine.video_ready(0);
        let has_camera = self.scene < 2 && self.camera && self.engine.video_ready(1);
        let placeholder = if self.scene == 2 {
            "Пауза"
        } else if !has_screen && !has_camera {
            if self.scene == 0 && self.screen && self.settings.window_mode && self.window.is_empty()
            {
                "Выбери окно для демонстрации"
            } else if self.camera || (self.scene == 0 && self.screen) {
                "Ожидаем кадр. Проверь источник и разрешения macOS"
            } else if self.scene == 1 {
                "Включи вебкамеру"
            } else {
                "Включи экран или вебкамеру"
            }
        } else {
            ""
        };
        if !placeholder.is_empty() {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                placeholder,
                egui::FontId::proportional(14.0),
                DIM,
            );
        }

        // Метки видоискателя в углах кадра.
        let marks = egui::Stroke::new(1.5, Color32::from_white_alpha(90));
        let frame_inner = rect.shrink(12.0);
        for (corner, dx, dy) in [
            (frame_inner.left_top(), 1.0, 1.0),
            (frame_inner.right_top(), -1.0, 1.0),
            (frame_inner.left_bottom(), 1.0, -1.0),
            (frame_inner.right_bottom(), -1.0, -1.0),
        ] {
            painter.line_segment([corner, corner + egui::vec2(14.0 * dx, 0.0)], marks);
            painter.line_segment([corner, corner + egui::vec2(0.0, 14.0 * dy)], marks);
        }

        // Рамка горит красным, пока идёт эфир.
        let (edge, thickness) = if live { (LIVE, 3.0) } else { (LINE, 1.0) };
        let border = rect.shrink(thickness / 2.0);
        let corners = [
            border.left_top(),
            border.right_top(),
            border.right_bottom(),
            border.left_bottom(),
        ];
        for idx in 0..4 {
            painter.line_segment(
                [corners[idx], corners[(idx + 1) % 4]],
                egui::Stroke::new(thickness, edge),
            );
        }

        let chip = |text: String, at: egui::Pos2, size: Vec2, fill: Color32, ink: Color32| {
            let area = egui::Rect::from_min_size(at, size);
            painter.rect_filled(area, 2, fill);
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::monospace(11.0),
                ink,
            );
        };
        chip(
            format!("PGM {}", self.scene + 1),
            egui::pos2(rect.left() + 24.0, rect.top() + 24.0),
            Vec2::new(58.0, 20.0),
            Color32::from_black_alpha(170),
            TEXT,
        );
        if live {
            chip(
                format!("● LIVE {}", self.timecode()),
                egui::pos2(rect.right() - 24.0 - 132.0, rect.top() + 24.0),
                Vec2::new(132.0, 20.0),
                LIVE,
                Color32::WHITE,
            );
        } else {
            chip(
                "OFF AIR".into(),
                egui::pos2(rect.right() - 24.0 - 68.0, rect.top() + 24.0),
                Vec2::new(68.0, 20.0),
                Color32::from_black_alpha(170),
                DIM,
            );
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new(SCENES[self.scene]).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(self.settings.quality.label())
                        .color(DIM)
                        .monospace(),
                );
            });
        });
    }

    fn destination(&mut self, ui: &mut egui::Ui) {
        ui.add_space(14.0);
        egui::Frame::default()
            .fill(PANEL)
            .stroke(egui::Stroke::new(1.0, LINE))
            .corner_radius(3)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                text_section(ui, "04", "YouTube");
                let busy = self.connecting.busy();
                ui.add_enabled_ui(!busy, |ui| {
                    ui.label(caps("Ключ трансляции"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.key)
                            .password(true)
                            .desired_width(f32::INFINITY)
                            .hint_text("Вставь ключ из YouTube Studio"),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(&mut self.settings.remember, "Хранить в Связке ключей")
                            .changed()
                            && !self.settings.remember
                        {
                            if let Err(err) = delete_generic_password(SERVICE, ACCOUNT) {
                                if err.code() != -25300 {
                                    self.error("Не удалось удалить сохранённый ключ.");
                                }
                            }
                        }
                        ui.checkbox(&mut self.settings.backup, "Резервный сервер");
                        egui::ComboBox::from_id_salt("quality")
                            .selected_text(self.settings.quality.label())
                            .show_ui(ui, |ui| {
                                for quality in Quality::ALL {
                                    ui.selectable_value(
                                        &mut self.settings.quality,
                                        quality,
                                        quality.label(),
                                    );
                                }
                            });
                    });
                });
                ui.hyperlink_to("Открыть YouTube Studio", "https://studio.youtube.com");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if busy {
                        let stop = ui
                            .add_enabled_ui(self.connecting != OutputStatus::Stopping, |ui| {
                                ui.add_sized(
                                    [150.0, 42.0],
                                    egui::Button::new(
                                        RichText::new("СТОП")
                                            .monospace()
                                            .size(15.0)
                                            .strong()
                                            .color(LIVE),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::new(1.5, LIVE)),
                                )
                                .clicked()
                            })
                            .inner;
                        if stop {
                            self.engine.stop();
                        }
                    } else if ui
                        .add_sized(
                            [150.0, 42.0],
                            egui::Button::new(
                                RichText::new("В ЭФИР")
                                    .monospace()
                                    .size(15.0)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(LIVE),
                        )
                        .clicked()
                    {
                        self.start();
                    }
                });
                let (status, dot, ink): (String, Color32, Color32) = match self.connecting {
                    OutputStatus::Connecting => ("Подключение…".into(), ACCENT, TEXT),
                    OutputStatus::Sending { dropped } => (
                        format!("Отправка · {} · потеряно {dropped} кадров", self.timecode()),
                        LIVE,
                        TEXT,
                    ),
                    OutputStatus::Reconnecting => ("Переподключение…".into(), WARN, TEXT),
                    OutputStatus::Stopping => ("Остановка…".into(), DIM, DIM),
                    _ => ("Готов к подключению".into(), DIM, DIM),
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(RichText::new("●").color(dot));
                    ui.label(RichText::new(status).color(ink));
                });
                if !self.message.is_empty() {
                    ui.label(RichText::new(&self.message).color(WARN));
                    if let Some(pane) = self.permission_link {
                        if ui.button("Открыть настройки macOS").clicked() {
                            let _ = std::process::Command::new("/usr/bin/open")
                                .arg(format!(
                                    "x-apple.systempreferences:com.apple.preference.security?{pane}"
                                ))
                                .spawn();
                        }
                    }
                }
            });
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let previous = self.settings.clone();
        self.update_permissions();
        let status = self.engine.status();
        if let OutputStatus::Failed(code) = status {
            if status != self.connecting {
                self.error(output_error(code));
            }
        }
        if self.allow_close && !status.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.connecting = status;
        if matches!(status, OutputStatus::Sending { .. }) {
            self.started.get_or_insert_with(Instant::now);
        }
        if !ctx.wants_keyboard_input() {
            for (idx, key) in [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3]
                .into_iter()
                .enumerate()
            {
                if ctx.input(|i| i.key_pressed(key)) {
                    self.choose_scene(idx);
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && status.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt = !self.allow_close;
        }

        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::default()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(20, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (mark, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().rect_filled(mark, 0, ACCENT);
                    ui.label(RichText::new("oblazes").size(21.0).strong().color(TEXT));
                    ui.label(
                        RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                            .monospace()
                            .size(11.0)
                            .color(DIM),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (text, ink, fill, edge) =
                            if matches!(self.connecting, OutputStatus::Sending { .. }) {
                                (
                                    format!("● В ЭФИРЕ {}", self.timecode()),
                                    Color32::WHITE,
                                    LIVE,
                                    LIVE,
                                )
                            } else {
                                ("OFF AIR".to_string(), DIM, Color32::TRANSPARENT, LINE)
                            };
                        egui::Frame::default()
                            .fill(fill)
                            .stroke(egui::Stroke::new(1.0, edge))
                            .corner_radius(2)
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.label(RichText::new(text).monospace().size(12.0).color(ink));
                            });
                    });
                });
            });

        egui::SidePanel::left("controls")
            .exact_width(255.0)
            .resizable(false)
            .frame(
                egui::Frame::default()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.scene_panel(ui);
                    ui.add_space(10.0);
                    self.audio_panel(ui);
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(BACKGROUND)
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.preview(ui);
                    self.destination(ui);
                });
            });

        if self.close_prompt {
            egui::Window::new("Закрыть oblazes?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label("Отправка потока будет остановлена.");
                    ui.horizontal(|ui| {
                        if ui.button("Остаться").clicked() {
                            self.close_prompt = false;
                        }
                        if ui.button("Остановить и закрыть").clicked() {
                            self.engine.stop();
                            self.allow_close = true;
                            self.close_prompt = false;
                        }
                    });
                });
        }

        if self.settings != previous {
            self.persist();
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

fn await_output(engine: &mut Engine) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match engine.status() {
            OutputStatus::Sending { .. } => return Ok(()),
            OutputStatus::Failed(code) => return Err(format!("RTMP output failed ({code})")),
            _ if Instant::now() >= deadline => return Err("Local output did not send bytes".into()),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn finish_output(engine: &mut Engine) -> Result<(), String> {
    engine.stop();
    engine.stop();
    let deadline = Instant::now() + Duration::from_secs(8);
    while engine.status().busy() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if engine.status() != OutputStatus::Idle {
        return Err("Output did not stop cleanly".into());
    }
    Ok(())
}

fn smoke_test(
    server: Option<String>,
    quality: Quality,
    mode: Option<String>,
    second: Option<String>,
) -> Result<(), String> {
    let mut engine =
        Engine::new(&std::env::temp_dir().join(format!("oblazes-smoke-{}", std::process::id())))?;
    engine.verify_scenes()?;
    if let Some(server) = server {
        engine.start(&server, "oblazes-test", quality)?;
        await_output(&mut engine)?;
        if engine.start(&server, "oblazes-test", quality).is_ok() {
            return Err("Started a second output during an active stream".into());
        }
        let duration = Duration::from_secs(if mode.as_deref() == Some("soak") {
            60
        } else {
            6
        });
        engine.exercise_output(mode.as_deref() == Some("reconnect"), duration)?;
        finish_output(&mut engine)?;
        if let Some(second) = second {
            engine.start(&second, "oblazes-test", Quality::Fhd30)?;
            await_output(&mut engine)?;
            std::thread::sleep(Duration::from_secs(3));
            finish_output(&mut engine)?;
        }
    }
    Ok(())
}

fn main() -> eframe::Result<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--self-test") {
        let server = args.next();
        let quality = args
            .next()
            .as_deref()
            .and_then(Quality::from_id)
            .unwrap_or_default();
        if let Err(err) = smoke_test(server, quality, args.next(), args.next()) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return Ok(());
    }

    engine::suppress_obs_logging();
    let log = platform::config_dir();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 740.0])
            .with_min_inner_size([790.0, 620.0])
            .with_app_id("local.oblazes.studio")
            .with_icon(app_icon()),
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "oblazes",
        options,
        Box::new(move |cc| {
            Ok(Box::new(Studio::new(
                &cc.egui_ctx,
                &log,
                Engine::new(&log)?,
            )))
        }),
    )
}

fn app_icon() -> egui::IconData {
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for y in 0_i32..64 {
        for x in 0_i32..64 {
            let dx = (x - 32).abs();
            let dy = (y - 32).abs();
            let corner_x = (dx - 20).max(0);
            let corner_y = (dy - 20).max(0);
            let px = if corner_x * corner_x + corner_y * corner_y > 110 {
                [0, 0, 0, 0]
            } else if (dx == 19 && (10..=15).contains(&dy))
                || (dy == 15 && (12..=19).contains(&dx))
                || ((28..=42).contains(&x) && (y - 32).abs() <= (42 - x) / 2)
            {
                [242, 179, 61, 255]
            } else {
                [20, 19, 17, 255]
            };
            rgba.extend(px);
        }
    }
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ConfigFixture(PathBuf);

    impl ConfigFixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "oblazes-settings-tests-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join("Kadr")).unwrap();
            std::fs::create_dir_all(root.join("oblazes")).unwrap();
            Self(root)
        }

        fn current(&self) -> PathBuf {
            self.0.join("oblazes/settings.json")
        }
        fn legacy(&self) -> PathBuf {
            self.0.join("Kadr/settings.json")
        }
    }

    impl Drop for ConfigFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_settings_default_to_full_hd_60() {
        let fixture = ConfigFixture::new();
        assert_eq!(load_settings(&fixture.current()).quality, Quality::Fhd60);
    }

    #[test]
    fn current_settings_override_legacy_configuration() {
        let fixture = ConfigFixture::new();
        std::fs::write(fixture.legacy(), r#"{"fade":false,"quality":"Qhd60"}"#).unwrap();
        std::fs::write(fixture.current(), r#"{"fade":true,"quality":"Fhd30"}"#).unwrap();
        let result = load_settings(&fixture.current());
        assert!(result.fade);
        assert_eq!(result.quality, Quality::Fhd30);
    }

    #[test]
    fn migrates_legacy_mixer_and_video_preference_without_accessing_old_key() {
        let fixture = ConfigFixture::new();
        let old = r#"{"remember":true,"fade":false,"corner":1,"volume":[0.5,1,1,1,1],"apps":["com.discord.app","",""]}"#;
        std::fs::write(fixture.legacy(), old).unwrap();
        let result = load_settings(&fixture.current());
        assert_eq!(result.quality, Quality::Fhd60);
        assert_eq!(result.corner, 1);
        assert_eq!(result.volume[0], 0.5);
        assert_eq!(result.apps[0], "com.discord.app");
        assert!(!result.fade);
        assert!(!result.remember);
        assert_eq!(std::fs::read_to_string(fixture.legacy()).unwrap(), old);
    }

    #[test]
    fn repairs_settings_that_are_outside_ui_bounds() {
        let fixture = ConfigFixture::new();
        std::fs::write(fixture.current(), r#"{"corner":99,"volume":[-0.5,1.2,0,0.6,1],"apps":["com.discord.app","com.discord.app","com.example.game"]}"#).unwrap();
        let result = load_settings(&fixture.current());
        assert_eq!(result.corner, 3);
        assert_eq!(result.volume, [0.0, 1.0, 0.0, 0.6, 1.0]);
        assert_eq!(result.apps, ["com.discord.app", "", "com.example.game"]);
    }

    #[test]
    fn corrupt_current_config_recovers_safely() {
        let fixture = ConfigFixture::new();
        std::fs::write(fixture.current(), b"not valid json").unwrap();
        assert!(load_settings(&fixture.current()) == Settings::default());
    }

    #[test]
    fn atomic_save_leaves_no_temporary_file_and_updates_profile() {
        let fixture = ConfigFixture::new();
        for quality in Quality::ALL {
            let settings = Settings {
                quality,
                remember: true,
                ..Settings::default()
            };
            save_settings(&fixture.current(), &settings).unwrap();
            assert!(load_settings(&fixture.current()) == settings);
            assert!(!fixture.current().with_extension("tmp").exists());
        }
    }

    #[test]
    fn serialization_only_stores_the_keychain_preference() {
        let json = serde_json::to_value(Settings {
            remember: true,
            ..Settings::default()
        })
        .unwrap();
        let fields = json.as_object().unwrap();
        assert!(fields["remember"].as_bool().unwrap());
        assert!(fields
            .keys()
            .all(|field| !field.contains("key") && !field.contains("password")));
    }

    #[test]
    fn high_quality_profile_labels_include_fps_and_configured_bitrate() {
        assert!(Quality::Qhd60.label().contains("1440p / 60 FPS"));
        assert!(Quality::Qhd60.label().contains("34 Мбит/с"));
        assert!(Quality::Fhd60.label().contains("17 Мбит/с"));
    }
}
