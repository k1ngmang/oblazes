use block2::RcBlock;
use core_foundation::{base::CFType, dictionary::CFDictionary, number::CFNumber, string::CFString};
use core_graphics::{
    display::CGDisplay,
    window::{
        create_description_from_array, create_window_list, kCGNullWindowID,
        kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
    },
};
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSString};
use std::{path::PathBuf, sync::mpsc::Sender};

pub type Options = Vec<(String, String)>;

pub fn config_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from);
    home.join("Library/Application Support/oblazes")
}

pub fn displays() -> Options {
    let main = CGDisplay::main().id;
    let mut ids = CGDisplay::active_displays().unwrap_or_default();
    ids.sort_by_key(|id| *id != main);
    ids.into_iter()
        .enumerate()
        .map(|(index, id)| {
            let display = CGDisplay::new(id);
            let name = if id == main {
                "Основной монитор".into()
            } else {
                format!("Монитор {}", index + 1)
            };
            (
                id.to_string(),
                format!(
                    "{name} · {}×{}",
                    display.pixels_wide(),
                    display.pixels_high()
                ),
            )
        })
        .collect()
}

pub fn windows() -> Options {
    let Some(ids) = create_window_list(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID,
    ) else {
        return Vec::new();
    };
    let Some(descriptions) = create_description_from_array(ids) else {
        return Vec::new();
    };
    let get = |item: &CFDictionary<CFString, CFType>, key: &str| {
        item.find(CFString::new(key)).map(|value| (*value).clone())
    };
    descriptions
        .iter()
        .filter_map(|item| {
            let layer = get(&item, "kCGWindowLayer")?
                .downcast::<CFNumber>()?
                .to_i64()?;
            let pid = get(&item, "kCGWindowOwnerPID")?
                .downcast::<CFNumber>()?
                .to_i64()?;
            if layer != 0 || pid == i64::from(std::process::id()) {
                return None;
            }
            let number = get(&item, "kCGWindowNumber")?
                .downcast::<CFNumber>()?
                .to_i64()?;
            let owner = get(&item, "kCGWindowOwnerName")?
                .downcast::<CFString>()?
                .to_string();
            let title = get(&item, "kCGWindowName")
                .and_then(|raw| raw.downcast::<CFString>())
                .map(|text| text.to_string())
                .unwrap_or_default();
            let label = if title.is_empty() {
                format!("{owner} · {number}")
            } else {
                format!("{owner} — {title}")
            };
            Some((number.to_string(), label))
        })
        .collect()
}

pub fn applications() -> Options {
    let workspace = NSWorkspace::sharedWorkspace();
    let mut apps: Options = workspace
        .runningApplications()
        .iter()
        .filter_map(|app| {
            let id = app.bundleIdentifier()?.to_string();
            let name = app.localizedName()?.to_string();
            (app.processIdentifier() as u32 != std::process::id() && app.activationPolicy().0 == 0)
                .then_some((id, name))
        })
        .collect();
    apps.sort_by_key(|(_, name)| name.to_lowercase());
    apps.dedup_by(|left, right| left.0 == right.0);
    apps
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

pub fn request_av_permission(camera: bool, tx: Sender<(bool, bool)>) {
    let media_type = NSString::from_str(if camera { "vide" } else { "soun" });
    let device = class!(AVCaptureDevice);
    let status: isize = unsafe { msg_send![device, authorizationStatusForMediaType: &*media_type] };
    if status == 0 {
        let callback = RcBlock::new(move |allowed: Bool| {
            let _ = tx.send((camera, allowed.as_bool()));
        });
        unsafe {
            let _: () = msg_send![device, requestAccessForMediaType: &*media_type, completionHandler: &*callback];
        }
    } else {
        let _ = tx.send((camera, status == 3));
    }
}

pub fn cameras() -> Options {
    let video = NSString::from_str("vide");
    unsafe {
        let devices: Retained<NSArray<AnyObject>> =
            msg_send![class!(AVCaptureDevice), devicesWithMediaType: &*video];
        devices
            .iter()
            .map(|device| {
                let id: Retained<NSString> = msg_send![&*device, uniqueID];
                let name: Retained<NSString> = msg_send![&*device, localizedName];
                (id.to_string(), name.to_string())
            })
            .collect()
    }
}
