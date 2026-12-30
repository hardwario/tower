//! Windows only: the USB device behind each FTDI serial port, from the Windows configuration
//! manager (cfgmgr32). `serialport` reads a port's serial number out of the port's own entry in
//! the device tree, and a Radio Dongle's has none (`FTDIBUS\VID_0403+PID_6015+\0000`); its parent,
//! the USB device, carries the whole number
//! (`USB\VID_0403&PID_6015\bc-usb-dongle-r1.0-8cf56936bcb1`). `port::windows_usb_serial` reads it
//! out of that text.

// The one exception to the crate's "safe Rust only": the device tree is only reachable through
// the Windows C API (`windows-sys` declares it and wraps nothing). Each call below gets a buffer
// that lives across it, together with its real length.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ptr;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_List_SizeW,
    CM_Get_Device_ID_ListW, CM_Get_Device_IDW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
    CM_Open_DevNode_Key, CM_REGISTRY_HARDWARE, CR_SUCCESS, MAX_DEVICE_ID_LEN, RegDisposition_OpenExisting,
};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW};

/// The FTDI serial ports plugged in now: by the port's name (`COM3`) the id of its parent, the USB
/// device. A port whose lookup fails at any step is left out.
pub(crate) fn ftdi_parents() -> HashMap<String, String> {
    ftdi_ports()
        .iter()
        .filter_map(|id| {
            let port = locate(id)?;
            Some((port_name(port)?, parent_id(port)?))
        })
        .collect()
}

/// The device ids of the present ports of FTDI's driver, each zero-terminated.
fn ftdi_ports() -> Vec<Vec<u16>> {
    let filter = wide("FTDIBUS");
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0;
    // SAFETY: `filter` is zero-terminated, `len` is a valid out pointer.
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, filter.as_ptr(), flags) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut list = vec![0u16; len as usize];
    // SAFETY: `list` holds `len` characters. A list that grew since is refused, not overrun.
    if unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), list.as_mut_ptr(), len, flags) } != CR_SUCCESS {
        return Vec::new();
    }
    // Zero-terminated ids one after another, then an empty one.
    list.split_inclusive(|&c| c == 0)
        .filter(|id| id.len() > 1)
        .map(<[u16]>::to_vec)
        .collect()
}

/// The device instance handle of a zero-terminated device id.
fn locate(id: &[u16]) -> Option<u32> {
    let mut device = 0;
    // SAFETY: `id` is zero-terminated (see `ftdi_ports`), `device` is a valid out pointer.
    let result = unsafe { CM_Locate_DevNodeW(&mut device, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    (result == CR_SUCCESS).then_some(device)
}

/// The `COMn` name of a port: the `PortName` value of its device's registry key.
fn port_name(port: u32) -> Option<String> {
    let mut key: HKEY = ptr::null_mut();
    // SAFETY: `key` is a valid out pointer; a key that opened is closed below.
    let result = unsafe {
        CM_Open_DevNode_Key(
            port,
            KEY_READ,
            0,
            RegDisposition_OpenExisting,
            &mut key,
            CM_REGISTRY_HARDWARE,
        )
    };
    if result != CR_SUCCESS {
        return None;
    }
    let value = wide("PortName");
    let mut name = [0u16; 64];
    let mut bytes = size_of_val(&name) as u32;
    // SAFETY: `value` is zero-terminated and `bytes` is the size of `name`; a longer value is
    // refused, and a string always comes back zero-terminated.
    let result = unsafe {
        RegGetValueW(
            key,
            ptr::null(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            name.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    // SAFETY: `key` was opened above and is not used again.
    unsafe { RegCloseKey(key) };
    (result == ERROR_SUCCESS).then(|| text(&name))
}

/// The device id of a device's parent.
fn parent_id(device: u32) -> Option<String> {
    let mut parent = 0;
    // SAFETY: `parent` is a valid out pointer.
    if unsafe { CM_Get_Parent(&mut parent, device, 0) } != CR_SUCCESS {
        return None;
    }
    let mut id = [0u16; MAX_DEVICE_ID_LEN as usize + 1];
    // SAFETY: the length passed is the buffer's.
    let result = unsafe { CM_Get_Device_IDW(parent, id.as_mut_ptr(), id.len() as u32, 0) };
    (result == CR_SUCCESS).then(|| text(&id))
}

/// `s` as a zero-terminated UTF-16 string.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The text of a buffer up to its first zero.
fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}
