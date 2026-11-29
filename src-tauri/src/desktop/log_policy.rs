//! Level policy for the Tauri log plugin file (`百积木.log`).
//!
//! Without a policy the plugin records TRACE from every crate. The `tracing`
//! span bridge, `h2`, `hyper_util`, `rustls`, `reqwest` and `keyring_core`
//! then filled the 5 MB file in under two hours, so the six retained files
//! covered only about ten hours. Third-party targets now record WARN and
//! above; first-party targets keep INFO.

/// Targets written by this application: the agent library, the desktop host,
/// the startup diagnostics target and frontend messages forwarded by the
/// plugin (`webview` or `webview:<location>`).
const FIRST_PARTY_LOG_TARGETS: [&str; 4] = [
    "bridge_agent",
    "bridge_agent_desktop",
    "desktop_startup",
    "webview",
];

const DESKTOP_LOG_FILE_MAX_BYTES: u128 = 5 * 1024 * 1024;
const DESKTOP_LOG_ROTATED_FILES: usize = 5;

pub(super) fn desktop_log_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri_plugin_log::Builder::new()
        .level(log::LevelFilter::Info)
        .filter(desktop_log_record_allowed)
        .max_file_size(DESKTOP_LOG_FILE_MAX_BYTES)
        .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepSome(
            DESKTOP_LOG_ROTATED_FILES,
        ))
        .build()
}

fn desktop_log_record_allowed(metadata: &log::Metadata<'_>) -> bool {
    let level = metadata.level();
    level <= log::Level::Warn
        || (level <= log::Level::Info && is_first_party_target(metadata.target()))
}

fn is_first_party_target(target: &str) -> bool {
    FIRST_PARTY_LOG_TARGETS.iter().any(|first_party| {
        target
            .strip_prefix(first_party)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    })
}

#[cfg(test)]
mod tests {
    use super::desktop_log_record_allowed;
    use log::{Level, MetadataBuilder};

    fn allowed(level: Level, target: &str) -> bool {
        desktop_log_record_allowed(&MetadataBuilder::new().level(level).target(target).build())
    }

    #[test]
    fn first_party_targets_keep_info() {
        for target in [
            "bridge_agent",
            "bridge_agent::runtime",
            "bridge_agent_desktop::local_app::adapters::monitor",
            "desktop_startup",
            "webview",
            "webview:tauri://localhost/assets/index.js:4:629",
        ] {
            assert!(allowed(Level::Info, target), "{target}");
        }
    }

    #[test]
    fn first_party_targets_drop_debug_and_trace() {
        assert!(!allowed(Level::Debug, "bridge_agent::runtime"));
        assert!(!allowed(Level::Trace, "bridge_agent_desktop"));
    }

    #[test]
    fn third_party_targets_only_keep_warnings_and_errors() {
        for target in [
            "tracing::span",
            "tracing::span::active",
            "h2::proto::streams::prioritize",
            "hyper_util::client::legacy::pool",
            "rustls::client::hs",
            "reqwest::connect",
            "keyring_core",
            "bridge_agent_helper",
            "webviews",
        ] {
            assert!(!allowed(Level::Info, target), "{target}");
            assert!(!allowed(Level::Debug, target), "{target}");
            assert!(allowed(Level::Warn, target), "{target}");
            assert!(allowed(Level::Error, target), "{target}");
        }
    }
}
