use std::{env, path::PathBuf, process::Command};

fn main() {
    let frameworks = "/Applications/OBS.app/Contents/Frameworks";
    println!("cargo:rustc-link-search=framework={frameworks}");
    println!("cargo:rustc-link-lib=framework=libobs");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{frameworks}");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-env-changed=OBS_HEADERS");
    let include = env::var("OBS_HEADERS").unwrap_or_else(|_| "../obs-source/libobs".into());
    let sdk = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .expect("xcrun");
    let sdk = String::from_utf8(sdk.stdout).expect("macOS SDK path");
    bindgen::Builder::default()
        .header("wrapper.h")
        .clang_args(["-isysroot", sdk.trim(), "-I", &include, "-I", "../simde", "-I", "."])
        .allowlist_function("obs_(get_source_properties|startup|shutdown|reset_(audio|video)|wait_for_destroy_queue|open_module|init_module|post_load_modules|scene_create_private|scene_release|scene_get_source|scene_add|sceneitem_remove|sceneitem_set_(visible|info2|order)|source_(create|create_private|release|set_volume|set_muted|set_audio_mixers|update|properties|get_width)|transition_(start|set|clear)|set_output_source|data_(create_from_json|release)|properties_(get|destroy)|property_list_item_(count|name|string|int)|volmeter_.*|add_raw_video_callback2|remove_raw_video_callback|get_(video|audio)|output_.*|service_(create|release)|video_encoder_create|audio_encoder_create|encoder_(set_video|set_audio|set_scaled_size|set_gpu_scale_type|set_frame_rate_divisor|release)|enum_encoder_types|set_audio_monitoring_device|set_default_(video|audio)_codec)")
        .allowlist_function("base_set_log_handler|signal_handler_(connect|disconnect)|calldata_get_data|os_gettime_ns|obs_register_source_s|obs_source_output_audio")
        .allowlist_var("OBS_SOURCE_AUDIO")
        .derive_default(true)
        .layout_tests(false)
        .generate()
        .expect("generate libobs bindings")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("obs.rs"))
        .expect("write libobs bindings");
}
