//! Whether the system reports access to the Internet, as computed by Windows
//! for the network icon of the taskbar. Virtual adapters without a route out
//! (Hyper-V switches, a VPN whose underlying network is gone) do not count.
//! TDLib does not watch the system network: the caller forwards changes.

/// Connectivity as reported by the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Internet {
    Available,
    /// No network, or only local access.
    Missing,
}

/// `None` when the system cannot tell (older Windows, other platforms, or a
/// hidden or unknown level): the caller must then leave TDLib alone.
pub fn internet() -> Option<Internet> {
    imp::level().and_then(from_level)
}

/// Maps `NL_NETWORK_CONNECTIVITY_LEVEL_HINT`.
fn from_level(level: i32) -> Option<Internet> {
    match level {
        // InternetAccess, ConstrainedInternetAccess
        3 | 4 => Some(Internet::Available),
        // None, LocalAccess
        1 | 2 => Some(Internet::Missing),
        // Unknown, Hidden, anything newer
        _ => None,
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::c_void;

    /// `NL_NETWORK_CONNECTIVITY_HINT`.
    #[repr(C)]
    #[derive(Default)]
    struct Hint {
        level: i32,
        cost: i32,
        approaching_data_limit: u8,
        over_data_limit: u8,
        roaming: u8,
    }

    type GetHint = unsafe extern "system" fn(*mut Hint) -> u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    /// `GetNetworkConnectivityHint` exists from Windows 10 2004: looked up at
    /// run time so older systems only lose this feature.
    fn function() -> Option<GetHint> {
        static FUNCTION: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
        let address = *FUNCTION.get_or_init(|| {
            let name: Vec<u16> = "iphlpapi.dll\0".encode_utf16().collect();
            // SAFETY: null-terminated UTF-16 name; the module stays loaded.
            let module = unsafe { LoadLibraryW(name.as_ptr()) };
            if module.is_null() {
                return None;
            }
            // SAFETY: valid module handle and null-terminated ASCII name.
            let address =
                unsafe { GetProcAddress(module, c"GetNetworkConnectivityHint".as_ptr().cast()) };
            (!address.is_null()).then_some(address as usize)
        });
        // SAFETY: the address comes from GetProcAddress for this exact
        // documented signature.
        address.map(|address| unsafe { std::mem::transmute::<usize, GetHint>(address) })
    }

    pub(super) fn level() -> Option<i32> {
        let get = function()?;
        let mut hint = Hint::default();
        // SAFETY: `hint` is a valid, writable NL_NETWORK_CONNECTIVITY_HINT.
        (unsafe { get(&mut hint) } == 0).then_some(hint.level)
    }
}

#[cfg(not(windows))]
mod imp {
    pub(super) fn level() -> Option<i32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_internet_levels_count_as_available_and_unknown_ones_are_left_alone() {
        assert_eq!(from_level(3), Some(Internet::Available));
        assert_eq!(from_level(4), Some(Internet::Available));
        assert_eq!(from_level(1), Some(Internet::Missing));
        assert_eq!(from_level(2), Some(Internet::Missing));
        for level in [0, 5, 6, -1] {
            assert_eq!(from_level(level), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_running_system_answers_without_failing() {
        // Any answer is valid; the call itself must not fail or crash.
        let _ = internet();
    }
}
