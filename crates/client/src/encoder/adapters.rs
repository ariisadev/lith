//! Local hardware inventory, independent of whether FFmpeg can use a driver. Only vendor
//! categories leave this module: never display registry paths, device IDs or serial numbers.
use std::collections::BTreeSet;

fn vendor(id: &str) -> &'static str {
    match id {
        "10de" => "NVIDIA",
        "1002" | "1022" => "AMD",
        "8086" => "Intel",
        _ => "Other",
    }
}

#[cfg(target_os = "linux")]
fn inventory() -> BTreeSet<&'static str> {
    use std::fs;
    let mut found = BTreeSet::new();
    for entry in fs::read_dir("/sys/bus/pci/devices")
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if fs::read_to_string(path.join("class")).is_ok_and(|class| class.starts_with("0x03"))
            && let Ok(id) = fs::read_to_string(path.join("vendor"))
        {
            found.insert(vendor(id.trim().trim_start_matches("0x")));
        }
    }
    found
}

#[cfg(any(windows, test))]
fn display_vendor(id: &str) -> Option<&'static str> {
    let lower = id.to_ascii_lowercase();
    let prefix = lower.strip_prefix("pci\\ven_")?;
    let id = prefix.split('&').next()?;
    (id.len() == 4 && id.bytes().all(|c| c.is_ascii_hexdigit())).then(|| vendor(id))
}

#[cfg(windows)]
fn inventory() -> BTreeSet<&'static str> {
    use windows_sys::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    let mut found = BTreeSet::new();
    for index in 0.. {
        let mut adapter = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        // Top-level adapters only. Monitor/EDID serial numbers are not requested.
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut adapter, 0) } == 0 {
            break;
        }
        let end = adapter
            .DeviceID
            .iter()
            .position(|v| *v == 0)
            .unwrap_or(adapter.DeviceID.len());
        if let Some(name) = display_vendor(&String::from_utf16_lossy(&adapter.DeviceID[..end])) {
            found.insert(name);
        }
    }
    found
}

#[cfg(not(any(windows, target_os = "linux")))]
fn inventory() -> BTreeSet<&'static str> {
    BTreeSet::new()
}

pub fn vendors() -> String {
    let found = inventory().into_iter().collect::<Vec<_>>().join(", ");
    if found.is_empty() {
        "Not identified".into()
    } else {
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_vendor_categories_are_reported() {
        assert_eq!(
            display_vendor(r"PCI\VEN_10DE&DEV_1234&PRIVATE_TAG"),
            Some("NVIDIA")
        );
        assert_eq!(display_vendor(r"pci\ven_1002&secret"), Some("AMD"));
        assert_eq!(display_vendor(r"PCI\VEN_8086"), Some("Intel"));
        assert_eq!(
            display_vendor(r"PCI\VEN_abcd&other-private-id"),
            Some("Other")
        );
        assert_eq!(display_vendor("not a supported display ID"), None);
        assert_eq!(display_vendor(r"PCI\VEN_fred"), None);
    }
}
