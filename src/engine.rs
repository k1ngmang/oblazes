use crate::stream::{self, OutputStatus, Quality};
use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::null_mut;
use std::sync::{
    atomic::{AtomicI32, AtomicU32, Ordering},
    Mutex,
};
use std::time::{Duration, Instant};

#[allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code
)]
mod ffi {
    include!(concat!(env!("OUT_DIR"), "/obs.rs"));
}
use ffi::*;

const FRAMEWORKS: &str = "/Applications/OBS.app/Contents/Frameworks";
use stream::PREVIEW;
const WIDTH: f32 = stream::CANVAS[0] as f32;
const HEIGHT: f32 = stream::CANVAS[1] as f32;
pub const VIDEO_KINDS: [&CStr; 2] = [c"screen_capture", c"macos-avcapture"];
const AUDIO_KINDS: [&CStr; 2] = [c"coreaudio_input_capture", c"sck_audio_capture"];

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

unsafe fn string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

struct Data(*mut obs_data_t);

impl Data {
    fn new(value: Value) -> Self {
        Self(unsafe { obs_data_create_from_json(cstring(&value.to_string()).as_ptr()) })
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        unsafe { obs_data_release(self.0) };
    }
}

pub struct PreviewState {
    pub pixels: Vec<u8>,
    pub ready: bool,
}

extern "C" fn preview_callback(context: *mut c_void, frame: *mut video_data) {
    let state = unsafe { &*(context.cast::<Mutex<PreviewState>>()) };
    let frame = unsafe { &*frame };
    if frame.data[0].is_null() || (frame.linesize[0] as usize) < PREVIEW[0] * 4 {
        return;
    }
    if let Ok(mut state) = state.try_lock() {
        for (y, dest) in state.pixels.chunks_exact_mut(PREVIEW[0] * 4).enumerate() {
            let src = unsafe {
                std::slice::from_raw_parts(
                    frame.data[0].add(y * frame.linesize[0] as usize),
                    dest.len(),
                )
            };
            dest.copy_from_slice(src);
        }
        for pixel in state.pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        state.ready = true;
    }
}

extern "C" fn meter_callback(context: *mut c_void, mag: *const f32, _: *const f32, _: *const f32) {
    let level = unsafe { &*context.cast::<AtomicU32>() };
    let value = unsafe { *mag };
    level.store(value.to_bits(), Ordering::Relaxed);
}

struct Meter {
    handle: *mut obs_volmeter_t,
    db: Box<AtomicU32>,
}

impl Meter {
    fn new(source: *mut obs_source_t) -> Option<Self> {
        unsafe {
            let handle = obs_volmeter_create(obs_fader_type_OBS_FADER_LOG);
            if handle.is_null() {
                return None;
            }
            let mut db = Box::new(AtomicU32::new(f32::NEG_INFINITY.to_bits()));
            obs_volmeter_add_callback(
                handle,
                Some(meter_callback),
                (&mut *db as *mut AtomicU32).cast(),
            );
            obs_volmeter_attach_source(handle, source);
            Some(Self { handle, db })
        }
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        unsafe {
            obs_volmeter_remove_callback(
                self.handle,
                Some(meter_callback),
                (&mut *self.db as *mut AtomicU32).cast(),
            );
            obs_volmeter_destroy(self.handle);
        }
    }
}

#[derive(Default)]
struct Audio {
    source: *mut obs_source_t,
    meter: Option<Meter>,
}

pub struct Engine {
    scenes: [*mut obs_scene_t; 3],
    transition: *mut obs_source_t,
    screen: *mut obs_source_t,
    camera: *mut obs_source_t,
    display_item: *mut obs_sceneitem_t,
    camera_items: [*mut obs_sceneitem_t; 2],
    audio: [Audio; 5],
    output: *mut obs_output_t,
    video_encoder: *mut obs_encoder_t,
    audio_encoder: *mut obs_encoder_t,
    service: *mut obs_service_t,
    connect_at: Option<Instant>,
    stop_requested: bool,
    timed_out: bool,
    stop_code: Box<AtomicI32>,
    pub preview: Box<Mutex<PreviewState>>,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

pub fn suppress_obs_logging() {
    unsafe extern "C" fn ignore(_: i32, _: *const c_char, _: va_list, _: *mut c_void) {}
    unsafe { base_set_log_handler(Some(ignore), null_mut()) };
}

pub fn screen_access(request: bool) -> bool {
    unsafe { CGPreflightScreenCaptureAccess() || (request && CGRequestScreenCaptureAccess()) }
}

impl Engine {
    pub fn new(config: &std::path::Path) -> Result<Self, String> {
        std::fs::create_dir_all(config).map_err(|err| err.to_string())?;
        let config = cstring(&config.to_string_lossy());
        unsafe {
            if !obs_startup(c"en-US".as_ptr(), config.as_ptr(), null_mut()) {
                return Err("Не удалось запустить libobs.".into());
            }
        }
        let mut engine = Self {
            scenes: [null_mut(); 3],
            transition: null_mut(),
            screen: null_mut(),
            camera: null_mut(),
            display_item: null_mut(),
            camera_items: [null_mut(); 2],
            audio: Default::default(),
            output: null_mut(),
            video_encoder: null_mut(),
            audio_encoder: null_mut(),
            service: null_mut(),
            connect_at: None,
            stop_requested: false,
            timed_out: false,
            stop_code: Box::new(AtomicI32::new(0)),
            preview: Box::new(Mutex::new(PreviewState {
                pixels: vec![0; PREVIEW[0] * PREVIEW[1] * 4],
                ready: false,
            })),
        };
        engine.initialize()?;
        Ok(engine)
    }

    fn initialize(&mut self) -> Result<(), String> {
        let graphics = cstring(&format!("{FRAMEWORKS}/libobs-metal.dylib"));
        unsafe {
            let mut video = obs_video_info {
                graphics_module: graphics.as_ptr(),
                fps_num: stream::CANVAS_FPS,
                fps_den: 1,
                base_width: WIDTH as u32,
                base_height: HEIGHT as u32,
                output_width: WIDTH as u32,
                output_height: HEIGHT as u32,
                output_format: video_format_VIDEO_FORMAT_NV12,
                gpu_conversion: true,
                colorspace: video_colorspace_VIDEO_CS_709,
                range: video_range_type_VIDEO_RANGE_PARTIAL,
                scale_type: obs_scale_type_OBS_SCALE_LANCZOS,
                ..Default::default()
            };
            let result = obs_reset_video(&mut video);
            if result != 0 {
                return Err(format!("Ошибка запуска Metal ({result})."));
            }
            if !obs_reset_audio(&obs_audio_info {
                samples_per_sec: stream::AUDIO_SAMPLE_RATE,
                speakers: speaker_layout_SPEAKERS_STEREO,
            }) {
                return Err("Не удалось запустить аудиодвижок.".into());
            }
            for name in [
                "mac-capture",
                "mac-avcapture",
                "obs-transitions",
                "mac-videotoolbox",
                "obs-ffmpeg",
                "obs-outputs",
                "rtmp-services",
                "obs-x264",
                "image-source",
            ] {
                let base = format!("/Applications/OBS.app/Contents/PlugIns/{name}.plugin/Contents");
                let binary = cstring(&format!("{base}/MacOS/{name}"));
                let resources = cstring(&format!("{base}/Resources"));
                let mut module = null_mut();
                let result = obs_open_module(&mut module, binary.as_ptr(), resources.as_ptr());
                if result != 0 || !obs_init_module(module) {
                    return Err(format!("Не загрузился модуль {name} ({result})."));
                }
            }
            obs_post_load_modules();
            for (scene, name) in self
                .scenes
                .iter_mut()
                .zip([c"Экран + вебка", c"Вебка", c"Пауза"])
            {
                *scene = obs_scene_create_private(name.as_ptr());
                if scene.is_null() {
                    return Err("Не удалось создать сцену.".into());
                }
            }
            self.transition = obs_source_create_private(
                c"fade_transition".as_ptr(),
                c"Переход".as_ptr(),
                null_mut(),
            );
            if self.transition.is_null() {
                return Err("Не удалось создать переход.".into());
            }
            obs_transition_set(self.transition, obs_scene_get_source(self.scenes[2]));
            obs_set_output_source(0, self.transition);
            let preview = video_scale_info {
                format: video_format_VIDEO_FORMAT_RGBA,
                width: PREVIEW[0] as u32,
                height: PREVIEW[1] as u32,
                range: video_range_type_VIDEO_RANGE_FULL,
                colorspace: video_colorspace_VIDEO_CS_709,
            };
            obs_add_raw_video_callback2(&preview, 2, Some(preview_callback), self.preview_ptr());
        }
        Ok(())
    }

    fn preview_ptr(&mut self) -> *mut c_void {
        (&mut *self.preview as *mut Mutex<PreviewState>).cast()
    }

    pub fn set_scene(&mut self, idx: usize, fade: bool) {
        unsafe {
            let scene = obs_scene_get_source(self.scenes[idx]);
            if fade {
                obs_transition_start(
                    self.transition,
                    obs_transition_mode_OBS_TRANSITION_MODE_AUTO,
                    250,
                    scene,
                );
            } else {
                obs_transition_set(self.transition, scene);
            }
        }
    }

    pub fn set_video(
        &mut self,
        idx: usize,
        enabled: bool,
        settings: Value,
        corner: usize,
    ) -> Result<(), String> {
        let kind = VIDEO_KINDS[idx];
        let data = Data::new(settings);
        unsafe {
            if idx == 0 {
                if !self.display_item.is_null() {
                    obs_sceneitem_remove(self.display_item);
                }
                obs_source_release(self.screen);
                self.screen = null_mut();
                self.display_item = null_mut();
                if enabled {
                    self.screen =
                        obs_source_create(kind.as_ptr(), c"Экран".as_ptr(), data.0, null_mut());
                    if self.screen.is_null() {
                        return Err("Не удалось захватить экран.".into());
                    }
                    obs_source_set_audio_mixers(self.screen, 0);
                    obs_source_set_muted(self.screen, true);
                    let item = obs_scene_add(self.scenes[0], self.screen);
                    if item.is_null() {
                        return Err("Не удалось добавить экран в сцену.".into());
                    }
                    self.display_item = item;
                    fit(self.display_item, 0.0, 0.0, WIDTH, HEIGHT);
                }
                if !self.camera_items[0].is_null() {
                    obs_sceneitem_set_order(
                        self.camera_items[0],
                        obs_order_movement_OBS_ORDER_MOVE_TOP,
                    );
                }
            } else {
                for item in self.camera_items {
                    if !item.is_null() {
                        obs_sceneitem_remove(item);
                    }
                }
                obs_source_release(self.camera);
                self.camera = null_mut();
                self.camera_items = [null_mut(); 2];
                if enabled {
                    self.camera =
                        obs_source_create(kind.as_ptr(), c"Вебкамера".as_ptr(), data.0, null_mut());
                    if self.camera.is_null() {
                        return Err("Не удалось открыть камеру.".into());
                    }
                    self.camera_items = [
                        obs_scene_add(self.scenes[0], self.camera),
                        obs_scene_add(self.scenes[1], self.camera),
                    ];
                    if self.camera_items.iter().any(|item| item.is_null()) {
                        return Err("Не удалось добавить камеру в сцену.".into());
                    }
                    fit(self.camera_items[1], 0.0, 0.0, WIDTH, HEIGHT);
                }
                self.set_corner(corner);
            }
        }
        Ok(())
    }

    pub fn set_corner(&self, corner: usize) {
        let item = self.camera_items[0];
        if !item.is_null() {
            let (x, y) = camera_position(corner);
            unsafe { fit(item, x, y, WIDTH / 4.0, HEIGHT / 4.0) };
        }
    }

    pub fn video_ready(&self, idx: usize) -> bool {
        let source = if idx == 0 { self.screen } else { self.camera };
        !source.is_null() && unsafe { obs_source_get_width(source) > 0 }
    }

    pub fn microphones(&self) -> Vec<(String, String)> {
        unsafe {
            let properties = obs_get_source_properties(AUDIO_KINDS[0].as_ptr());
            if properties.is_null() {
                return Vec::new();
            }
            let prop = obs_properties_get(properties, c"device_id".as_ptr());
            let mut items = Vec::new();
            if !prop.is_null() {
                for idx in 0..obs_property_list_item_count(prop) {
                    let id = string(obs_property_list_item_string(prop, idx));
                    let label = string(obs_property_list_item_name(prop, idx));
                    if !id.is_empty() && !label.is_empty() {
                        items.push((id, label));
                    }
                }
            }
            obs_properties_destroy(properties);
            items
        }
    }

    pub fn set_audio(&mut self, idx: usize, settings: Option<Value>) -> Result<(), String> {
        let audio = &mut self.audio[idx];
        unsafe {
            obs_set_output_source(idx as u32 + 1, null_mut());
            audio.meter = None;
            obs_source_release(audio.source);
            audio.source = null_mut();
            if let Some(settings) = settings {
                let data = Data::new(settings);
                let kind = AUDIO_KINDS[usize::from(idx != 0)];
                let name = [
                    c"Микрофон",
                    c"Звук Mac",
                    c"Приложение 1",
                    c"Приложение 2",
                    c"Приложение 3",
                ][idx];
                audio.source = obs_source_create(kind.as_ptr(), name.as_ptr(), data.0, null_mut());
                if audio.source.is_null() {
                    return Err(format!(
                        "Не удалось открыть источник «{}».",
                        name.to_string_lossy()
                    ));
                }
                obs_source_set_audio_mixers(audio.source, 1);
                audio.meter = Meter::new(audio.source);
                obs_set_output_source(idx as u32 + 1, audio.source);
            }
        }
        Ok(())
    }

    pub fn mix(&self, idx: usize, gain: f32, muted: bool) {
        let source = self.audio[idx].source;
        if !source.is_null() {
            unsafe {
                obs_source_set_volume(source, gain);
                obs_source_set_muted(source, muted);
            }
        }
    }

    pub fn meter(&self, idx: usize) -> f32 {
        self.audio[idx].meter.as_ref().map_or(0.0, |meter| {
            meter_fraction(f32::from_bits(meter.db.load(Ordering::Relaxed)))
        })
    }

    pub fn start(&mut self, server: &str, key: &str, quality: Quality) -> Result<(), String> {
        if self.status().busy() {
            return Err("Дождись завершения текущей отправки.".into());
        }
        self.release_output();
        let spec = quality.spec();
        let video_settings = Data::new(
            json!({"bitrate": spec.kbps, "rate_control": "CBR", "keyint_sec": stream::KEYFRAME_SECS, "profile": "high", "preset": "veryfast", "bframes": true}),
        );
        let audio_settings = Data::new(json!({"bitrate": stream::AUDIO_KBPS}));
        let output_settings = Data::new(json!({"dyn_bitrate": true}));
        let service_settings = Data::new(json!({"server": server, "key": key}));
        unsafe {
            for encoder in [c"com.apple.videotoolbox.videoencoder.ave.avc", c"obs_x264"] {
                self.video_encoder = obs_video_encoder_create(
                    encoder.as_ptr(),
                    c"H.264".as_ptr(),
                    video_settings.0,
                    null_mut(),
                );
                if !self.video_encoder.is_null() {
                    break;
                }
            }
            self.audio_encoder = obs_audio_encoder_create(
                c"ffmpeg_aac".as_ptr(),
                c"AAC".as_ptr(),
                audio_settings.0,
                0,
                null_mut(),
            );
            self.service = obs_service_create(
                c"rtmp_custom".as_ptr(),
                c"YouTube".as_ptr(),
                service_settings.0,
                null_mut(),
            );
            self.output = obs_output_create(
                c"rtmp_output".as_ptr(),
                c"YouTube RTMPS".as_ptr(),
                output_settings.0,
                null_mut(),
            );
            if self.video_encoder.is_null()
                || self.audio_encoder.is_null()
                || self.service.is_null()
                || self.output.is_null()
            {
                self.release_output();
                return Err("Не удалось подготовить кодировщики или RTMPS.".into());
            }
            obs_encoder_set_video(self.video_encoder, obs_get_video());
            if [spec.width, spec.height] != stream::CANVAS {
                obs_encoder_set_scaled_size(self.video_encoder, spec.width, spec.height);
                obs_encoder_set_gpu_scale_type(
                    self.video_encoder,
                    obs_scale_type_OBS_SCALE_LANCZOS,
                );
            }
            if !obs_encoder_set_frame_rate_divisor(self.video_encoder, spec.fps_divisor()) {
                self.release_output();
                return Err("Кодировщик не принял частоту кадров.".into());
            }
            obs_encoder_set_audio(self.audio_encoder, obs_get_audio());
            obs_output_set_video_encoder(self.output, self.video_encoder);
            obs_output_set_audio_encoder(self.output, self.audio_encoder, 0);
            obs_output_set_service(self.output, self.service);
            obs_output_set_reconnect_settings(self.output, 6, 2);
            signal_handler_connect(
                obs_output_get_signal_handler(self.output),
                c"stop".as_ptr(),
                Some(output_stopped),
                self.stop_context(),
            );
            self.stop_requested = false;
            self.timed_out = false;
            self.stop_code
                .store(stream::PENDING_STOP, Ordering::Release);
            self.connect_at = Some(Instant::now());
            if !obs_output_start(self.output) {
                self.stop_code.store(0, Ordering::Release);
                self.release_output();
                return Err("Не удалось запустить отправку.".into());
            }
        }
        Ok(())
    }

    fn stop_context(&self) -> *mut c_void {
        (&*self.stop_code as *const AtomicI32).cast_mut().cast()
    }

    pub fn stop(&mut self) {
        if !self.output.is_null()
            && !self.stop_requested
            && self.stop_code.load(Ordering::Acquire) == stream::PENDING_STOP
        {
            self.stop_requested = true;
            unsafe { obs_output_stop(self.output) };
        }
    }

    pub fn status(&mut self) -> OutputStatus {
        if self.output.is_null() {
            return OutputStatus::Idle;
        }
        let status = unsafe {
            let code = self.stop_code.load(Ordering::Acquire);
            if self.timed_out && code != stream::PENDING_STOP {
                return OutputStatus::Failed(stream::CONNECTION_TIMEOUT);
            }
            OutputStatus::from_output(
                code,
                self.stop_requested,
                obs_output_reconnecting(self.output),
                obs_output_active(self.output) && obs_output_get_total_bytes(self.output) > 0,
                obs_output_get_frames_dropped(self.output),
            )
        };
        match status {
            OutputStatus::Sending { .. } | OutputStatus::Reconnecting => self.connect_at = None,
            OutputStatus::Connecting
                if self
                    .connect_at
                    .is_some_and(|time| time.elapsed() >= Duration::from_secs(20)) =>
            {
                self.timed_out = true;
                self.stop();
                return OutputStatus::Stopping;
            }
            _ => {}
        }
        status
    }

    fn release_output(&mut self) {
        unsafe {
            if !self.output.is_null() {
                if self.stop_code.load(Ordering::Acquire) == stream::PENDING_STOP {
                    obs_output_force_stop(self.output);
                }
                signal_handler_disconnect(
                    obs_output_get_signal_handler(self.output),
                    c"stop".as_ptr(),
                    Some(output_stopped),
                    self.stop_context(),
                );
                obs_output_release(self.output);
                self.output = null_mut();
            }
            obs_encoder_release(self.video_encoder);
            obs_encoder_release(self.audio_encoder);
            obs_service_release(self.service);
            self.video_encoder = null_mut();
            self.audio_encoder = null_mut();
            self.service = null_mut();
        }
    }
}

unsafe extern "C" fn output_stopped(context: *mut c_void, data: *mut calldata_t) {
    let result = unsafe { &*context.cast::<AtomicI32>() };
    let mut code = 0_i64;
    unsafe {
        calldata_get_data(
            data,
            c"code".as_ptr(),
            (&mut code as *mut i64).cast(),
            std::mem::size_of::<i64>(),
        );
    }
    result.store(code as i32, Ordering::Release);
}

fn meter_fraction(db: f32) -> f32 {
    if db.is_finite() {
        ((db + 60.0) / 60.0).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn camera_position(corner: usize) -> (f32, f32) {
    let margin = WIDTH / 54.0;
    let x = if corner.is_multiple_of(2) {
        margin
    } else {
        WIDTH * 0.75 - margin
    };
    let y = if corner < 2 {
        margin
    } else {
        HEIGHT * 0.75 - margin
    };
    (x, y)
}

unsafe fn fit(item: *mut obs_sceneitem_t, x: f32, y: f32, width: f32, height: f32) {
    let vector = |x, y| vec2 {
        __bindgen_anon_1: vec2__bindgen_ty_1 {
            __bindgen_anon_1: vec2__bindgen_ty_1__bindgen_ty_1 { x, y },
        },
    };
    let transform = obs_transform_info {
        pos: vector(x, y),
        scale: vector(1.0, 1.0),
        alignment: 5,
        bounds: vector(width, height),
        bounds_type: obs_bounds_type_OBS_BOUNDS_SCALE_INNER,
        ..Default::default()
    };
    obs_sceneitem_set_info2(item, &transform);
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.release_output();
        unsafe {
            if !self.transition.is_null() {
                obs_remove_raw_video_callback(Some(preview_callback), self.preview_ptr());
                obs_set_output_source(0, null_mut());
                obs_transition_clear(self.transition);
                obs_source_release(self.transition);
            }
            for idx in 0..self.audio.len() {
                let _ = self.set_audio(idx, None);
            }
            for scene in self.scenes {
                obs_scene_release(scene);
            }
            obs_source_release(self.screen);
            obs_source_release(self.camera);
            obs_wait_for_destroy_queue();
            obs_shutdown();
        }
    }
}

impl Engine {
    pub fn verify_scenes(&mut self) -> Result<(), String> {
        for (idx, color) in [0xff0000ff_u32, 0xffff0000_u32].into_iter().enumerate() {
            let settings = Data::new(json!({
                "width": stream::CANVAS[0], "height": stream::CANVAS[1], "color": color
            }));
            let source = unsafe {
                obs_source_create_private(
                    c"color_source_v3".as_ptr(),
                    c"Test card".as_ptr(),
                    settings.0,
                )
            };
            if source.is_null() {
                return Err("Failed to create test card".into());
            }
            unsafe {
                obs_scene_add(self.scenes[idx], source);
                obs_source_release(source);
            }
        }
        for (idx, fade) in [(0, false), (1, true), (2, false), (0, false)] {
            self.set_scene(idx, fade);
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let [red, green, blue, alpha] = {
                    let frame = self.preview.lock().map_err(|err| err.to_string())?;
                    let center = 4 * (PREVIEW[0] * (PREVIEW[1] / 2) + PREVIEW[0] / 2);
                    <[u8; 4]>::try_from(&frame.pixels[center..center + 4]).unwrap()
                };
                let matches = match idx {
                    0 => red > 220 && green < 35 && blue < 35,
                    1 => blue > 220 && green < 35 && red < 35,
                    _ => red < 20 && green < 20 && blue < 20,
                };
                if alpha == 255 && matches {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!("Unexpected preview ({red}, {green}, {blue}) after switching to scene {idx}"));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        Ok(())
    }

    pub fn exercise_output(
        &mut self,
        expect_reconnect: bool,
        duration: Duration,
    ) -> Result<(), String> {
        unsafe extern "C" fn name(_: *mut c_void) -> *const c_char {
            c"Test tone".as_ptr()
        }
        unsafe extern "C" fn create(_: *mut obs_data_t, source: *mut obs_source_t) -> *mut c_void {
            source.cast()
        }
        unsafe extern "C" fn destroy(_: *mut c_void) {}

        unsafe {
            let info = obs_source_info {
                id: c"oblazes_test_tone".as_ptr(),
                type_: obs_source_type_OBS_SOURCE_TYPE_INPUT,
                output_flags: OBS_SOURCE_AUDIO,
                get_name: Some(name),
                create: Some(create),
                destroy: Some(destroy),
                ..Default::default()
            };
            obs_register_source_s(&info, std::mem::size_of::<obs_source_info>());
            let source = obs_source_create_private(
                c"oblazes_test_tone".as_ptr(),
                c"Test tone".as_ptr(),
                null_mut(),
            );
            if source.is_null() {
                return Err("Failed to create test tone".into());
            }
            self.audio[0].source = source;
            self.audio[0].meter = Meter::new(source);
            obs_source_set_audio_mixers(source, 1);
            obs_set_output_source(1, source);
        }
        let mut samples = [0.0_f32; 441];
        let mut phase = 0.0_f32;
        let start = Instant::now();
        let mut next = start;
        let mut stage = 0;
        let mut seen_loud = false;
        let mut reconnecting = false;
        let mut recovered = None;
        loop {
            let elapsed = start.elapsed();
            if elapsed >= Duration::from_secs(2) && stage == 0 {
                self.set_scene(1, true);
                self.mix(0, 1.0, true);
                stage = 1;
            }
            if elapsed >= Duration::from_secs(3) && stage == 1 {
                self.mix(0, 1.0, false);
                stage = 2;
            }
            match self.status() {
                OutputStatus::Reconnecting => reconnecting = true,
                OutputStatus::Sending { .. } if reconnecting => {
                    recovered.get_or_insert_with(Instant::now);
                }
                OutputStatus::Failed(code) => {
                    return Err(format!("Output stopped during test ({code})"))
                }
                _ => {}
            }
            if (!expect_reconnect && elapsed >= duration)
                || recovered.is_some_and(|time| time.elapsed() >= Duration::from_secs(3))
            {
                break;
            }
            if expect_reconnect && elapsed >= Duration::from_secs(25) {
                return Err("Output never recovered after disconnect".into());
            }
            for sample in &mut samples {
                *sample = 0.25 * phase.sin();
                phase = (phase + std::f32::consts::TAU * 440.0 / stream::AUDIO_SAMPLE_RATE as f32)
                    % std::f32::consts::TAU;
            }
            unsafe {
                let mut data = obs_source_audio {
                    frames: samples.len() as u32,
                    speakers: speaker_layout_SPEAKERS_MONO,
                    format: audio_format_AUDIO_FORMAT_FLOAT,
                    samples_per_sec: stream::AUDIO_SAMPLE_RATE,
                    timestamp: os_gettime_ns(),
                    ..Default::default()
                };
                data.data[0] = samples.as_ptr().cast();
                obs_source_output_audio(self.audio[0].source, &data);
            }
            seen_loud |= self.meter(0) > 0.4;
            next += Duration::from_millis(10);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        if !seen_loud {
            return Err("Audio meter never registered the tone".into());
        }
        if expect_reconnect {
            println!("Output reconnected and resumed");
        }
        self.set_audio(0, None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_camera_position_fits_canvas_with_a_positive_margin() {
        for corner in 0..4 {
            let (x, y) = camera_position(corner);
            assert!(x > 0.0 && y > 0.0);
            assert!(x + WIDTH / 4.0 < WIDTH && y + HEIGHT / 4.0 < HEIGHT);
        }
    }

    #[test]
    fn camera_corner_order_matches_picker() {
        let [tl, tr, bl, br] = [0, 1, 2, 3].map(camera_position);
        assert!(tl.0 < tr.0 && tl.1 < bl.1);
        assert_eq!((tl.0, tr.0, tl.1, bl.1), (bl.0, br.0, tr.1, br.1));
    }

    #[test]
    fn camera_margin_scales_with_canvas() {
        let (left, top) = camera_position(0);
        let (right, bottom) = camera_position(3);
        assert!((WIDTH - right - WIDTH / 4.0 - left).abs() < 0.001);
        assert!((HEIGHT - bottom - HEIGHT / 4.0 - top).abs() < 0.001);
    }

    #[test]
    fn meter_clamps_values_to_display_range() {
        assert_eq!(meter_fraction(-80.0), 0.0);
        assert_eq!(meter_fraction(-30.0), 0.5);
        assert_eq!(meter_fraction(3.0), 1.0);
    }

    #[test]
    fn meter_handles_silence_and_invalid_samples() {
        assert_eq!(meter_fraction(f32::NEG_INFINITY), 0.0);
        assert_eq!(meter_fraction(f32::NAN), 0.0);
    }

    #[test]
    fn preview_ignores_a_frame_without_data() {
        let mut buffer = Mutex::new(PreviewState {
            pixels: vec![0; PREVIEW[0] * PREVIEW[1] * 4],
            ready: false,
        });
        preview_callback(
            (&mut buffer as *mut Mutex<PreviewState>).cast(),
            &mut video_data::default(),
        );
        assert!(!buffer.into_inner().unwrap().ready);
    }

    #[test]
    fn preview_honors_source_stride_and_outputs_opaque_pixels() {
        let width = PREVIEW[0] * 4;
        let stride = width + 64;
        let mut source = vec![0; stride * PREVIEW[1]];
        for row in 0..PREVIEW[1] {
            source[row * stride..row * stride + width].fill((row % 251) as u8);
        }
        let mut frame = video_data::default();
        frame.data[0] = source.as_mut_ptr();
        frame.linesize[0] = stride as u32;
        let mut buffer = Mutex::new(PreviewState {
            pixels: vec![0; width * PREVIEW[1]],
            ready: false,
        });
        preview_callback((&mut buffer as *mut Mutex<PreviewState>).cast(), &mut frame);
        let output = buffer.into_inner().unwrap();
        assert!(output.ready);
        for row in 0..PREVIEW[1] {
            assert_eq!(
                &output.pixels[row * width..row * width + 4],
                &[(row % 251) as u8, (row % 251) as u8, (row % 251) as u8, 255]
            );
        }
    }
}
