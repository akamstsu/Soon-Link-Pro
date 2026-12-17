//! Installer-only migration of the default appearance of existing virtual endpoints.

use windows::{
    core::{Result, GUID, PROPVARIANT},
    Win32::{
        Devices::FunctionDiscovery::{
            PKEY_DeviceClass_IconPath, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName,
        },
        Media::Audio::{
            eCapture, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE,
            DEVICE_STATEMASK_ALL,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize,
                StructuredStorage::{PropVariantChangeType, PROPVAR_CHANGE_FLAGS},
                CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ, STGM_READWRITE,
            },
            Variant::VT_LPWSTR,
        },
        UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY},
    },
};

// The endpoint builder's underlying interface path and description. Require
// both the USB interface and an exact product label before opening for writes.
const INTERFACE_FMTID: GUID = GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc);
const INTERFACE_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: INTERFACE_FMTID,
    pid: 2,
};
const INTERFACE_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: INTERFACE_FMTID,
    pid: 6,
};

const ICON_LINE: &str = r"%windir%\system32\mmres.dll,-3012";
const ICON_MIC: &str = r"%windir%\system32\mmres.dll,-3014";
const ICON_SPEAKERS: &str = r"%windir%\system32\mmres.dll,-3030";

#[derive(Clone, Copy)]
enum Direction {
    Playback,
    Capture,
}

fn legacy_bus(path: &str, interface: &str) -> Option<usize> {
    if !path
        .to_ascii_uppercase()
        .starts_with(r"{1}.USB\VID_1209&PID_0001&MI_00\")
    {
        return None;
    }
    let bus = interface
        .strip_prefix("Soon Link Pro Virtual ")?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)?;
    (interface == crate::usb_audio::name(bus)).then_some(bus)
}

fn old_appearance(direction: Direction, name: &str, icon: &str) -> (bool, bool) {
    let (new_name, old_icon) = match direction {
        Direction::Playback => (
            matches!(name, "扬声器" | "Speakers" | "线路输出" | "Line Out"),
            ICON_SPEAKERS,
        ),
        Direction::Capture => (
            matches!(name, "麦克风" | "Microphone" | "线路输入" | "Line In"),
            ICON_MIC,
        ),
    };
    (new_name, icon.eq_ignore_ascii_case(old_icon))
}

fn text(store: &IPropertyStore, key: &PROPERTYKEY) -> String {
    // The store and the returned PROPVARIANT are owned by the COM apartment.
    unsafe { store.GetValue(key) }
        .map(|value| value.to_string())
        .unwrap_or_default()
}

fn pending(store: &IPropertyStore, direction: Direction) -> (Option<usize>, bool) {
    let Some(bus) = legacy_bus(&text(store, &INTERFACE_PATH), &text(store, &INTERFACE_NAME)) else {
        return (None, false);
    };
    let label = text(store, &PKEY_Device_DeviceDesc);
    let (default_name, old_icon) =
        old_appearance(direction, &label, &text(store, &PKEY_DeviceClass_IconPath));
    // Also allow retrying a partial migration whose label was already written.
    (
        (default_name || label == crate::usb_audio::endpoint_label(bus)).then_some(bus),
        old_icon,
    )
}

fn migrate_endpoint(device: &IMMDevice, direction: Direction) -> Result<bool> {
    unsafe {
        let read = device.OpenPropertyStore(STGM_READ)?;
        if pending(&read, direction) == (None, false) {
            return Ok(true);
        }
        drop(read);
        let store = device.OpenPropertyStore(STGM_READWRITE)?;
        // Read again after opening for writes so a change made since the
        // initial lookup isn't overwritten.
        let (bus, icon) = pending(&store, direction);
        let label = bus.map(crate::usb_audio::endpoint_label);
        let update = [
            (PKEY_Device_DeviceDesc, label.as_deref()),
            (PKEY_DeviceClass_IconPath, icon.then_some(ICON_LINE)),
            (INTERFACE_NAME, bus.map(|_| crate::usb_audio::PRODUCT_NAME)),
        ];
        if bus.is_none() && !icon {
            return Ok(true);
        }
        for (key, value) in &update {
            if let Some(value) = value {
                let source = PROPVARIANT::from(*value);
                let mut target = PROPVARIANT::default();
                PropVariantChangeType(&mut target, &source, PROPVAR_CHANGE_FLAGS(0), VT_LPWSTR)?;
                store.SetValue(key, &target)?;
            }
        }
        store.Commit()?;
        drop(store);
        let read = device.OpenPropertyStore(STGM_READ)?;
        let name_ok = bus.is_none_or(|bus| {
            text(&read, &PKEY_Device_FriendlyName) == crate::usb_audio::endpoint_name(bus)
        });
        Ok(name_ok
            && (!icon || text(&read, &PKEY_DeviceClass_IconPath).eq_ignore_ascii_case(ICON_LINE)))
    }
}

pub fn migrate() -> Result<bool> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mut complete = true;
        for (flow, direction) in [
            (eRender, Direction::Playback),
            (eCapture, Direction::Capture),
        ] {
            let endpoints = devices.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL))?;
            for index in 0..endpoints.GetCount()? {
                match endpoints
                    .Item(index)
                    .and_then(|device| migrate_endpoint(&device, direction))
                {
                    Ok(true) => {}
                    _ => complete = false,
                }
            }
        }
        Ok(complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_requires_the_project_usb_path_and_an_exact_bus_label() {
        let own_path = r"{1}.USB\VID_1209&PID_0001&MI_00\3&3242EDBF&0&0000";
        assert_eq!(legacy_bus(own_path, "Soon Link Pro Virtual 1"), Some(0));
        assert_eq!(legacy_bus(own_path, "Soon Link Pro Virtual 01"), None);
        assert_eq!(legacy_bus(own_path, "Soon Link Pro Virtual 1 other"), None);
        assert_eq!(
            legacy_bus(
                r"{1}.TUSBAUDIO_ENUM\VID_1ACC&PID_1A61&KS\123",
                "Soon Link Pro Virtual 1",
            ),
            None
        );
    }

    #[test]
    fn default_appearance_is_replaced_without_touching_custom_fields() {
        assert_eq!(
            old_appearance(Direction::Capture, "麦克风", ICON_MIC),
            (true, true)
        );
        assert_eq!(
            old_appearance(Direction::Playback, "Speakers", ICON_SPEAKERS),
            (true, true)
        );
        assert_eq!(
            old_appearance(Direction::Capture, "My live mic", ICON_MIC),
            (false, true)
        );
        assert_eq!(
            old_appearance(Direction::Playback, "扬声器", "my-icon.ico"),
            (true, false)
        );
        assert_eq!(
            old_appearance(Direction::Playback, "线路输出", ICON_LINE),
            (true, false)
        );
    }
}
