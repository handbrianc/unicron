//! Bind policy (task 7.6): loopback default, and the startup warning for any
//! explicitly configured non-loopback bind — which must say the dashboard is
//! unauthenticated.

#![cfg(feature = "ssr")]

use std::net::SocketAddr;

use unicron_config::Config;
use unicron_server::serve::{non_loopback_warning, terminal_exposure_warning};

#[test]
fn default_bind_is_loopback_8080() {
    assert_eq!(Config::default().bind_addr(), "127.0.0.1:8080");
}

#[test]
fn loopback_binds_need_no_warning() {
    for bind in ["127.0.0.1:8080", "127.0.0.1:0", "[::1]:9000"] {
        let addr: SocketAddr = bind.parse().unwrap();
        assert!(non_loopback_warning(&addr).is_none(), "{bind} warned");
    }
}

#[test]
fn non_loopback_binds_warn_they_are_unauthenticated() {
    for bind in ["0.0.0.0:8080", "192.168.1.10:8080", "[::]:9000"] {
        let addr: SocketAddr = bind.parse().unwrap();
        let warning = non_loopback_warning(&addr).unwrap_or_else(|| panic!("{bind} no warning"));
        assert!(warning.contains("unauthenticated"), "{warning}");
        assert!(
            warning.contains(bind.split(':').next().unwrap()),
            "{warning}"
        );
    }
}

#[test]
fn enabled_terminal_on_loopback_binds_needs_no_exposure_warning() {
    for bind in ["127.0.0.1:8080", "127.0.0.1:0", "[::1]:9000"] {
        let addr: SocketAddr = bind.parse().unwrap();
        assert!(
            terminal_exposure_warning(&addr, true).is_none(),
            "{bind} warned"
        );
        assert!(terminal_exposure_warning(&addr, false).is_none());
    }
}

#[test]
fn enabled_terminal_on_non_loopback_binds_warns_loudly() {
    for bind in ["0.0.0.0:8080", "192.168.1.10:8080", "[::]:9000"] {
        let addr: SocketAddr = bind.parse().unwrap();
        // Disabled terminal: no exposure warning even on a public bind.
        assert!(terminal_exposure_warning(&addr, false).is_none(), "{bind}");
        let warning =
            terminal_exposure_warning(&addr, true).unwrap_or_else(|| panic!("{bind} no warning"));
        assert!(warning.contains("UNICRON_TERMINAL"), "{warning}");
        assert!(warning.contains("arbitrary commands"), "{warning}");
        assert!(warning.contains("Unicron process user"), "{warning}");
        assert!(
            warning.contains(bind.split(':').next().unwrap()),
            "{warning}"
        );
    }
}
