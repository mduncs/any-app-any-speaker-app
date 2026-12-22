//! Offscreen icon rendering and read-only primary-interface inventory.
use audio_types::AppInfo;
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained},
    runtime::AnyObject,
};
use objc2_foundation::{NSData, NSDictionary, NSPoint, NSRect, NSSize, NSString};
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

pub fn app_icon(app: &AppInfo) -> Option<Vec<u8>> {
    objc2::rc::autoreleasepool(|_| unsafe {
        let path = app
            .pids
            .iter()
            .find_map(|pid| crate::identity::resolve(*pid, &app.id.0).app_path)?;
        let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let image: Retained<AnyObject> =
            msg_send![&workspace, iconForFile: &*NSString::from_str(path.to_str()?)];
        let allocated: Allocated<AnyObject> = msg_send![class!(NSBitmapImageRep), alloc];
        let bitmap: Option<Retained<AnyObject>> = msg_send![allocated,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
            pixelsWide: 128isize, pixelsHigh: 128isize, bitsPerSample: 8isize,
            samplesPerPixel: 4isize, hasAlpha: true, isPlanar: false,
            colorSpaceName: &*NSString::from_str("NSDeviceRGBColorSpace"),
            bytesPerRow: 512isize, bitsPerPixel: 32isize];
        let bitmap = bitmap?;
        let pixels: *mut u8 = msg_send![&bitmap, bitmapData];
        if pixels.is_null() {
            return None;
        }
        std::ptr::write_bytes(pixels, 0, 128 * 128 * 4);
        let context: Option<Retained<AnyObject>> =
            msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: &*bitmap];
        let context = context?;
        let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: &*context];
        let rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(128., 128.));
        let _: () = msg_send![&image, drawInRect: rect, fromRect: NSRect::new(NSPoint::new(0.,0.),NSSize::new(0.,0.)), operation: 2usize, fraction: 1.0f64];
        let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
        let properties = NSDictionary::<NSString, AnyObject>::new();
        // NSBitmapImageFileType::PNG = 4. Nothing is written to disk.
        let data: Option<Retained<NSData>> =
            msg_send![&bitmap, representationUsingType: 4usize, properties: &*properties];
        let data = data?;
        if data.len() > 48 * 1024 {
            return None;
        }
        Some(data.to_vec())
    })
}
/// These OS inventory commands neither scan Wi-Fi nor ask for location access.
/// CoreWLAN is deliberately not linked; macOS band is always unknown.
pub fn network() -> Option<(&'static str, Option<f64>)> {
    type Cached = Option<(std::time::Instant, Option<(&'static str, Option<f64>)>)>;
    static CACHE: std::sync::Mutex<Cached> = std::sync::Mutex::new(None);
    let mut cache = CACHE.lock().ok()?;
    if let Some((time, value)) = *cache {
        if time.elapsed().as_secs() < 30 {
            return value;
        }
    }
    let value = read_network();
    *cache = Some((std::time::Instant::now(), value));
    value
}
fn read_network() -> Option<(&'static str, Option<f64>)> {
    let route = std::process::Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()
        .ok()?;
    if !route.status.success() {
        return None;
    }
    let route = String::from_utf8(route.stdout).ok()?;
    let interface = route
        .lines()
        .find_map(|line| line.trim().strip_prefix("interface:").map(str::trim))?;
    let ports = std::process::Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()
        .ok()?;
    let ports = String::from_utf8(ports.stdout).ok()?;
    let mut kind = "other";
    for block in ports.split("Hardware Port:").skip(1) {
        if block.lines().any(|line| {
            line.trim()
                .strip_prefix("Device:")
                .is_some_and(|v| v.trim() == interface)
        }) {
            let name = block.lines().next().unwrap_or("").to_lowercase();
            kind = if name.contains("wi-fi") || name.contains("airport") {
                "wifi"
            } else if name.contains("ethernet") {
                "ethernet"
            } else {
                "other"
            };
            break;
        }
    }
    Some((kind, None))
}
