//! Read-only inventory: shell icons and the primary physical interface.
use audio_types::AppInfo;
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{HANDLE, SIZE},
        Graphics::Gdi::*,
        NetworkManagement::{IpHelper::*, WiFi::*},
        Networking::WinSock::*,
        UI::Shell::*,
    },
};

pub fn app_icon(app: &AppInfo) -> Option<Vec<u8>> {
    let _com = crate::platform::Com::enter().ok()?;
    let path = app
        .pids
        .iter()
        .find_map(|pid| crate::platform::exe_path(*pid))?;
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }.ok()?;
    let bitmap = unsafe {
        factory.GetImage(
            SIZE { cx: 128, cy: 128 },
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
        )
    }
    .ok()?;
    let result = bitmap_png(bitmap);
    unsafe {
        let _ = DeleteObject(bitmap.into());
    }
    result
}
fn bitmap_png(bitmap: HBITMAP) -> Option<Vec<u8>> {
    let mut object = BITMAP::default();
    if unsafe {
        GetObjectW(
            bitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut object as *mut BITMAP).cast()),
        )
    } == 0
    {
        return None;
    }
    let (w, h) = (object.bmWidth, object.bmHeight.abs());
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        return None;
    }
    let rows = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            h as u32,
            Some(bgra.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = DeleteDC(dc);
    }
    if rows != h {
        return None;
    }
    let mut rgba = vec![0u8; 128 * 128 * 4];
    let opaque = bgra.chunks_exact(4).all(|p| p[3] == 0);
    for y in 0..128 {
        for x in 0..128 {
            let source = ((y * h as usize / 128) * w as usize + x * w as usize / 128) * 4;
            let target = (y * 128 + x) * 4;
            let alpha = if opaque { 255 } else { bgra[source + 3] };
            for (c, b) in [2, 1, 0].into_iter().enumerate() {
                rgba[target + c] = if alpha == 0 {
                    0
                } else {
                    ((bgra[source + b] as u32 * 255) / alpha as u32).min(255) as u8
                };
            }
            rgba[target + 3] = alpha;
        }
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 128, 128);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Best);
        encoder.write_header().ok()?.write_image_data(&rgba).ok()?;
    }
    (bytes.len() <= 48 * 1024).then_some(bytes)
}
/// GetBestInterfaceEx only consults the routing table; it sends no packet.
pub fn network() -> Option<(&'static str, Option<f64>)> {
    let mut address = SOCKADDR_IN {
        sin_family: AF_INET,
        ..Default::default()
    };
    address.sin_addr.S_un.S_addr = u32::from_ne_bytes([1, 1, 1, 1]);
    let mut index = 0;
    if unsafe { GetBestInterfaceEx((&address as *const SOCKADDR_IN).cast(), &mut index) } != 0 {
        return None;
    }
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: index,
        ..Default::default()
    };
    if unsafe { GetIfEntry2(&mut row) }.0 != 0 {
        return None;
    }
    let kind = match row.Type {
        6 => "ethernet",
        71 => "wifi",
        _ => "other",
    };
    Some((
        kind,
        if kind == "wifi" {
            wifi_band(&row.InterfaceGuid)
        } else {
            None
        },
    ))
}
fn frequency_band(mut mhz: u32) -> Option<f64> {
    // The SDK field name says MHz; some driver versions return kHz.
    if mhz > 100_000 {
        mhz /= 1000;
    }
    match mhz {
        2400..=2500 => Some(2.4),
        4900..=5900 => Some(5.),
        5925..=7125 => Some(6.),
        _ => None,
    }
}
fn wifi_band(guid: &windows::core::GUID) -> Option<f64> {
    let mut handle = HANDLE::default();
    let mut version = 0;
    if unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) } != 0 {
        return None;
    }
    let mut size = 0;
    let mut data = std::ptr::null_mut();
    // Opcode 19 omits BSSID and needs no location permission:
    // https://learn.microsoft.com/windows/win32/api/wlanapi/ne-wlanapi-wlan_intf_opcode
    let status = unsafe {
        WlanQueryInterface(
            handle,
            guid,
            WLAN_INTF_OPCODE(19),
            None,
            &mut size,
            &mut data,
            None,
        )
    };
    let result = if status == 0 && !data.is_null() && size >= 32 {
        // Six 32-bit fields, then linksInfo. Frequency follows padded UCHAR id.
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
        let count = u32::from_ne_bytes(bytes[20..24].try_into().unwrap());
        (count > 0)
            .then(|| u32::from_ne_bytes(bytes[28..32].try_into().unwrap()))
            .and_then(frequency_band)
    } else {
        None
    };
    unsafe {
        if !data.is_null() {
            WlanFreeMemory(data);
        }
        let _ = WlanCloseHandle(handle, None);
    }
    result
}
#[cfg(test)]
mod tests {
    #[test]
    fn own_test_executable_icon_is_a_small_128_pixel_png() {
        let app = audio_types::AppInfo {
            id: audio_types::AppId("test:icon".into()),
            display_name: "Icon test".into(),
            pids: vec![std::process::id()],
            is_playing: false,
        };
        let bytes =
            super::app_icon(&app).expect("the shell supplies an icon for this test executable");
        assert!(bytes.len() <= 48 * 1024);
        let reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        assert_eq!((reader.info().width, reader.info().height), (128, 128));
    }

    #[test]
    fn bands_accept_mhz_and_khz_without_guessing() {
        assert_eq!(super::frequency_band(2412), Some(2.4));
        assert_eq!(super::frequency_band(5180000), Some(5.));
        assert_eq!(super::frequency_band(6115), Some(6.));
        assert_eq!(super::frequency_band(0), None);
    }
}
