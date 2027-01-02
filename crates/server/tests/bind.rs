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
fn terminal_exposure_warning_needs_no_warning_on_loopback_binds() {
    for bind in ["127.0.0.1:8080", "127.0.0.1:0", "[::1]:9000"] {
        let addr: SocketAddr = bind.parse().unwrap();
        for override_value in [None, Some(true), Some(false)] {
            assert!(
                terminal_exposure_warning(&addr, override_value).is_none(),
                "{bind} warned for {override_value:?}"
            );
        }
    }
}

#[test]
fn default_enabled_terminal_on_non_loopback_binds_warns_loudly() {
    for bind in ["0.0.0.0:8080", "192.168.1.10:8080", "[::]:9000"] {
        let addr: SocketAddr = bind.parse().unwrap();
        // Explicit disable: no exposure warning even on a public bind.
        assert!(
            terminal_exposure_warning(&addr, Some(false)).is_none(),
            "{bind}"
        );
        // Default-enabled (unset/blank env, even with a persisted UI opt-out:
        // the dashboard can re-enable it) and explicit enable both warn.
        for override_value in [None, Some(true)] {
            let warning = terminal_exposure_warning(&addr, override_value)
                .unwrap_or_else(|| panic!("{bind} no warning for {override_value:?}"));
            assert!(warning.contains("UNICRON_TERMINAL"), "{warning}");
            assert!(warning.contains("arbitrary commands"), "{warning}");
            assert!(warning.contains("Unicron process user"), "{warning}");
            assert!(
                warning.contains(bind.split(':').next().unwrap()),
                "{warning}"
            );
        }
    }
}

#[test]
fn persisted_terminal_opt_out_does_not_suppress_the_startup_exposure_warning() {
    // The startup warning is resolved before the persisted stack starts and
    // deliberately ignores the persisted opt-out because the UI can re-enable
    // the terminal at runtime; only an explicit disabling env value silences
    // it.
    let addr: SocketAddr = "0.0.0.0:8080".parse().unwrap();
    assert!(terminal_exposure_warning(&addr, None).is_some());
    assert!(terminal_exposure_warning(&addr, Some(false)).is_none());
}
