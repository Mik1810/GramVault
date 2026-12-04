//! Whether the system reports access to the Internet: on Windows as computed
//! for the network icon of the taskbar (virtual adapters without a route out,
//! such as Hyper-V switches or a VPN whose underlying network is gone, do not
//! count); on Linux as NetworkManager's connectivity check reports it.
//! TDLib does not watch the system network: the caller forwards changes.

/// Connectivity as reported by the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Internet {
    Available,
    /// No network, or only local access.
    Missing,
}

/// `None` when the system cannot tell (older Windows, Linux without
/// NetworkManager, other platforms, or a hidden or unknown level): the caller
/// must then leave TDLib alone. Cheap enough to call on every loop turn.
pub fn internet() -> Option<Internet> {
    imp::internet()
}

/// Maps `NL_NETWORK_CONNECTIVITY_LEVEL_HINT`.
#[cfg_attr(not(windows), allow(dead_code))]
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

/// Maps NetworkManager's `NMConnectivityState`. `checked` says whether its
/// connectivity check is on: without it NetworkManager only guesses from the
/// routes (WSL reports LIMITED with a working Internet), so only NONE, no
/// network at all, still counts as missing.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn from_connectivity(state: u32, checked: bool) -> Option<Internet> {
    match state {
        // NM_CONNECTIVITY_FULL
        4 => Some(Internet::Available),
        // NM_CONNECTIVITY_NONE
        1 => Some(Internet::Missing),
        // PORTAL (a captive portal not yet passed), LIMITED (a network
        // without a route to the Internet): only when actually checked.
        2 | 3 if checked => Some(Internet::Missing),
        // UNKNOWN (no check yet), anything newer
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

    fn level() -> Option<i32> {
        let get = function()?;
        let mut hint = Hint::default();
        // SAFETY: `hint` is a valid, writable NL_NETWORK_CONNECTIVITY_HINT.
        (unsafe { get(&mut hint) } == 0).then_some(hint.level)
    }

    pub(super) fn internet() -> Option<super::Internet> {
        level().and_then(super::from_level)
    }
}

/// NetworkManager on the system bus, read by a thread of its own once a
/// second: a reading is a load from memory, never a D-Bus round trip on the
/// caller's thread (the session's async runtime).
#[cfg(target_os = "linux")]
mod imp {
    use std::sync::Once;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;
    use zbus::Connection;
    use zbus::proxy::{Builder, CacheProperties, Proxy};

    /// No reading: no system bus, no NetworkManager, or not read yet.
    const UNKNOWN: u32 = u32::MAX;
    /// The connectivity state, with this bit set when NetworkManager checks it.
    const CHECKED: u32 = 1 << 16;
    static STATE: AtomicU32 = AtomicU32::new(UNKNOWN);
    const EVERY: Duration = Duration::from_secs(1);
    /// NetworkManager missing or gone: look for it again this often.
    const RETRY: Duration = Duration::from_secs(10);

    async fn connect() -> zbus::Result<Proxy<'static>> {
        let connection = Connection::system().await?;
        Builder::<Proxy<'static>>::new(&connection)
            .destination("org.freedesktop.NetworkManager")
            .path("/org/freedesktop/NetworkManager")
            .interface("org.freedesktop.NetworkManager")
            .cache_properties(CacheProperties::No)
            .build()
            .await
    }

    fn watch() {
        loop {
            if let Ok(proxy) = zbus::block_on(connect()) {
                while let Ok(state) = zbus::block_on(proxy.get_property::<u32>("Connectivity")) {
                    // Older NetworkManager has no such property: not checked.
                    let checked =
                        zbus::block_on(proxy.get_property::<bool>("ConnectivityCheckEnabled"))
                            .unwrap_or(false);
                    STATE.store(
                        (state & 0xffff) | if checked { CHECKED } else { 0 },
                        Ordering::Relaxed,
                    );
                    std::thread::sleep(EVERY);
                }
            }
            STATE.store(UNKNOWN, Ordering::Relaxed);
            std::thread::sleep(RETRY);
        }
    }

    /// The raw reading, for the live test: `None` without NetworkManager.
    #[cfg(test)]
    pub(super) fn raw() -> Option<(u32, bool)> {
        match STATE.load(Ordering::Relaxed) {
            UNKNOWN => None,
            state => Some((state & 0xffff, state & CHECKED != 0)),
        }
    }

    pub(super) fn internet() -> Option<super::Internet> {
        static START: Once = Once::new();
        START.call_once(|| {
            // Without the thread the system simply cannot tell.
            let _ = std::thread::Builder::new()
                .name("gramvault-network".into())
                .spawn(watch);
        });
        match STATE.load(Ordering::Relaxed) {
            UNKNOWN => None,
            state => super::from_connectivity(state & 0xffff, state & CHECKED != 0),
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    pub(super) fn internet() -> Option<super::Internet> {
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

    #[test]
    fn only_full_connectivity_counts_and_a_guess_never_declares_it_missing() {
        for checked in [true, false] {
            assert_eq!(from_connectivity(4, checked), Some(Internet::Available));
            assert_eq!(from_connectivity(1, checked), Some(Internet::Missing));
            for state in [0, 5, 99] {
                assert_eq!(from_connectivity(state, checked), None);
            }
        }
        // Portal and limited count only when NetworkManager actually checks.
        for state in [2, 3] {
            assert_eq!(from_connectivity(state, true), Some(Internet::Missing));
            assert_eq!(from_connectivity(state, false), None);
        }
    }

    /// Prints what the running system reports, after the Linux reader has
    /// had time for a first reading:
    /// `cargo test -p gramvault-platform reports_ -- --ignored --nocapture`.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "reads the live system"]
    fn reports_the_live_connectivity() {
        let _ = internet();
        std::thread::sleep(std::time::Duration::from_secs(3));
        println!("internet: {:?}", internet());
        #[cfg(target_os = "linux")]
        println!("NetworkManager (state, checked): {:?}", imp::raw());
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn the_running_system_answers_without_failing() {
        // Any answer is valid; the call itself must not fail or crash.
        let _ = internet();
    }
}
