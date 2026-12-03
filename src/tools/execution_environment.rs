//! Captured execution-host environment for native Agent Bash.
//!
//! The Bash fixture captures the launched host on first use. Debug output
//! redacts values.
//!
//! Authorized commands can read ordinary user credentials that the host
//! environment already contains. This composition is not an operating-system
//! sandbox.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use super::environment::ToolEnvironment;
use super::workspace::Workspace;
use super::workspace_python::{self, PythonSelection};

const SHELL_STARTUP: &[&str] = &["BASH_ENV", "ENV", "SHELLOPTS", "BASHOPTS"];

const CONTROL_KEYS: &[&str] = &[
    "RUSTX_SUPERVISOR_ROLE",
    "RUSTX_SUPERVISOR_COMMAND",
    "RUSTX_SUPERVISOR_ANCHOR_PID_FILE",
    "RUSTX_SUPERVISOR_PROGRAM",
    "RUSTX_COMMAND_ENVIRONMENT_FILE",
    "RUSTX_INTERACTIVE_CONTROL",
    "RUSTX_INTERACTIVE_INNER_CONTROL",
    "RUSTX_INTERACTIVE_ANCHOR_PID_FILE",
    "RUSTX_PHYSICAL_CONTINUATION",
];

const PYTHON_ACTIVATION: &[&str] = &[
    "PYTHONHOME",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONEXECUTABLE",
    "__PYVENV_LAUNCHER__",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "CONDA_PROMPT_MODIFIER",
    "CONDA_SHLVL",
    "CONDA_PYTHON_EXE",
    "_CE_CONDA",
    "_CE_M",
];

const UV_BOOTSTRAP_DROPS: &[&str] = &[
    "UV_VENV_CLEAR",
    "UV_VENV_SEED",
    "UV_PROJECT",
    "UV_PROJECT_ENVIRONMENT",
];

/// One captured host environment. Values are not part of [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ExecutionHost {
    entries: BTreeMap<String, String>,
    omitted_non_unicode: u32,
    closed: Option<&'static str>,
}

impl std::fmt::Debug for ExecutionHost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "ExecutionHost {{ entries: {}, omitted_non_unicode: {}, closed: {:?} }}",
            self.entries.len(),
            self.omitted_non_unicode,
            self.closed
        )
    }
}

impl ExecutionHost {
    fn from_unicode(
        entries: BTreeMap<String, String>,
        omitted_non_unicode: u32,
        closed: Option<&'static str>,
    ) -> Self {
        Self {
            entries,
            omitted_non_unicode,
            closed,
        }
    }
}

fn host_slot() -> &'static OnceLock<Arc<ExecutionHost>> {
    static HOST: OnceLock<Arc<ExecutionHost>> = OnceLock::new();
    &HOST
}

/// The launched host, captured on first use.
pub(crate) fn current() -> Arc<ExecutionHost> {
    Arc::clone(host_slot().get_or_init(|| Arc::new(capture_process())))
}

fn capture_process() -> ExecutionHost {
    let mut entries = BTreeMap::new();
    let mut omitted = 0u32;
    let mut closed = None;
    for (key, value) in std::env::vars_os() {
        let Some(key) = key.to_str() else {
            omitted = omitted.saturating_add(1);
            continue;
        };
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            omitted = omitted.saturating_add(1);
            continue;
        }
        let Some(value) = value.to_str() else {
            omitted = omitted.saturating_add(1);
            if key == "PATH" || key == "HOME" {
                closed = Some("PATH or HOME is not Unicode");
            }
            continue;
        };
        entries.insert(key.to_owned(), value.to_owned());
    }
    ExecutionHost::from_unicode(entries, omitted, closed)
}

/// The environment a uv or interpreter probe inherits from the host.
pub(crate) fn bootstrap_environment(host: &ExecutionHost) -> Vec<(String, String)> {
    let mut entries = host
        .entries
        .iter()
        .filter(|(key, _)| !excluded_from_bootstrap(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    super::environment::apply_git_execution_environment(&mut entries);
    entries
}

fn excluded_from_bootstrap(key: &str) -> bool {
    UV_BOOTSTRAP_DROPS.contains(&key)
        || PYTHON_ACTIVATION.contains(&key)
        || SHELL_STARTUP.contains(&key)
        || key.starts_with("BASH_FUNC_")
        || CONTROL_KEYS.contains(&key)
        || key.starts_with("RUSTX_TEST_")
}

/// Resolves the command environment the Bash supervisor will apply.
pub(crate) fn command_entries(
    environment: &ToolEnvironment,
    workspace: &Workspace,
) -> Result<Vec<(String, String)>, String> {
    let selection = workspace_python::fixture_selection(workspace.root());
    compose(current().as_ref(), environment, &selection).map_err(str::to_owned)
}

/// Composes one native Bash environment from an explicit host snapshot.
pub(crate) fn compose(
    host: &ExecutionHost,
    base: &ToolEnvironment,
    selection: &PythonSelection,
) -> Result<Vec<(String, String)>, &'static str> {
    if let Some(reason) = host.closed {
        return Err(reason);
    }
    if selection.guard_unavailable {
        return Err(
            "Workspace Python is unavailable and no executable Python guard can be installed",
        );
    }
    let mut entries = host.entries.clone();
    for (key, value) in base.authorized_entries() {
        entries.insert(key.clone(), value.clone());
    }
    entries.retain(|key, _| !excluded_after_overrides(key));
    for key in PYTHON_ACTIVATION {
        entries.remove(*key);
    }
    let mut path = String::new();
    for directory in &selection.path_prefix {
        push_path(&mut path, &directory.display().to_string());
    }
    if let Some(host_path) = entries.get("PATH") {
        let inherited = host_path.clone();
        push_path(&mut path, &inherited);
    }
    entries.insert("PATH".to_owned(), path);
    if selection.virtual_env.is_none() && !selection.diagnostic.is_empty() {
        entries.insert(
            workspace_python::GUARD_MESSAGE_KEY.to_owned(),
            selection.diagnostic.clone(),
        );
    }
    if let Some(virtual_env) = &selection.virtual_env {
        entries.insert("VIRTUAL_ENV".to_owned(), virtual_env.display().to_string());
    }
    if !entries.contains_key("LANG") {
        entries.insert("LANG".to_owned(), "C.UTF-8".to_owned());
    }
    if !entries.contains_key("LC_ALL") {
        entries.insert("LC_ALL".to_owned(), "C.UTF-8".to_owned());
    }
    let mut entries = entries.into_iter().collect();
    super::environment::apply_git_execution_environment(&mut entries);
    Ok(entries)
}

fn excluded_after_overrides(key: &str) -> bool {
    SHELL_STARTUP.contains(&key)
        || key.starts_with("BASH_FUNC_")
        || CONTROL_KEYS.contains(&key)
        || key.starts_with("RUSTX_TEST_")
}

fn push_path(path: &mut String, addition: &str) {
    if addition.is_empty() {
        return;
    }
    if !path.is_empty() {
        path.push(':');
    }
    path.push_str(addition);
}

#[cfg(test)]
pub(crate) fn host_from_entries(entries: Vec<(&str, &str)>) -> ExecutionHost {
    ExecutionHost::from_unicode(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect(),
        0,
        None,
    )
}

#[cfg(test)]
pub(crate) fn closed_host() -> ExecutionHost {
    ExecutionHost::from_unicode(BTreeMap::new(), 1, Some("PATH or HOME is not Unicode"))
}

#[cfg(test)]
mod tests {
    use super::{PYTHON_ACTIVATION, compose, excluded_after_overrides, host_from_entries};
    use crate::tools::environment::ToolEnvironment;
    use crate::tools::workspace_python::PythonSelection;
    use std::path::PathBuf;

    fn selection(ready: bool) -> PythonSelection {
        if ready {
            PythonSelection {
                path_prefix: vec![
                    PathBuf::from("/work/.venv/bin"),
                    PathBuf::from("/guards/ready"),
                ],
                virtual_env: Some(PathBuf::from("/work/.venv")),
                diagnostic: String::new(),
                guard_unavailable: false,
            }
        } else {
            PythonSelection {
                path_prefix: vec![PathBuf::from("/guards/missing")],
                virtual_env: None,
                diagnostic: "Workspace Python is not ready".to_owned(),
                guard_unavailable: false,
            }
        }
    }

    #[test]
    fn u01_host_home_and_path_survive_and_workspace_python_is_prefixed() {
        let host = host_from_entries(vec![
            ("HOME", "/users/ada"),
            ("PATH", "/usr/bin:/bin"),
            ("HTTPS_PROXY", "http://proxy.example"),
            ("LC_ALL", "en_US.UTF-8"),
        ]);
        let entries = compose(&host, &ToolEnvironment::new(), &selection(true)).expect("composed");
        let map: std::collections::BTreeMap<_, _> = entries.into_iter().collect();
        assert_eq!(map.get("HOME").map(String::as_str), Some("/users/ada"));
        assert_eq!(
            map.get("PATH").map(String::as_str),
            Some("/work/.venv/bin:/guards/ready:/usr/bin:/bin")
        );
        assert_eq!(
            map.get("VIRTUAL_ENV").map(String::as_str),
            Some("/work/.venv")
        );
        assert_eq!(
            map.get("HTTPS_PROXY").map(String::as_str),
            Some("http://proxy.example")
        );
        assert_eq!(map.get("LC_ALL").map(String::as_str), Some("en_US.UTF-8"));
        assert!(!format!("{host:?}").contains("/users/ada"));
    }

    #[test]
    fn u02_configured_path_is_the_base_and_the_venv_still_wins() {
        let host = host_from_entries(vec![("HOME", "/users/ada"), ("PATH", "/usr/bin")]);
        let configured = ToolEnvironment::from_configured([
            ("PATH".to_owned(), "/custom/bin".to_owned()),
            ("HOME".to_owned(), "/users/override".to_owned()),
        ])
        .expect("configured");
        let map: std::collections::BTreeMap<_, _> = compose(&host, &configured, &selection(true))
            .expect("composed")
            .into_iter()
            .collect();
        assert_eq!(map.get("HOME").map(String::as_str), Some("/users/override"));
        assert_eq!(
            map.get("PATH").map(String::as_str),
            Some("/work/.venv/bin:/guards/ready:/custom/bin")
        );
    }

    #[test]
    fn u03_shell_startup_and_control_keys_are_removed_after_overrides() {
        let host = host_from_entries(vec![
            ("PATH", "/usr/bin"),
            ("HOME", "/users/ada"),
            ("BASH_ENV", "/tmp/early"),
            ("RUSTX_SUPERVISOR_ROLE", "parent"),
            ("RUSTX_TEST_INJECT", "1"),
            ("UV_OFFLINE", "1"),
        ]);
        let configured = ToolEnvironment::from_configured([
            ("BASH_ENV".to_owned(), "/tmp/again".to_owned()),
            ("ENV".to_owned(), "/tmp/env".to_owned()),
            (
                "BASH_FUNC_python%%".to_owned(),
                "() { /usr/bin/python; }".to_owned(),
            ),
            (
                "RUSTX_COMMAND_ENVIRONMENT_FILE".to_owned(),
                "secret".to_owned(),
            ),
        ])
        .expect("configured");
        let map: std::collections::BTreeMap<_, _> = compose(&host, &configured, &selection(false))
            .expect("composed")
            .into_iter()
            .collect();
        for key in [
            "BASH_ENV",
            "ENV",
            "BASH_FUNC_python%%",
            "RUSTX_COMMAND_ENVIRONMENT_FILE",
            "RUSTX_SUPERVISOR_ROLE",
            "RUSTX_TEST_INJECT",
        ] {
            assert!(!map.contains_key(key), "{key} must be absent");
        }
        assert_eq!(map.get("UV_OFFLINE").map(String::as_str), Some("1"));
        assert!(!map.contains_key("UV_PROJECT_ENVIRONMENT"));
        assert!(excluded_after_overrides("BASH_FUNC_python%%"));
    }

    #[test]
    fn u13_python_activation_keys_are_removed_until_the_workspace_env_is_ready() {
        let mut pairs = vec![("PATH", "/usr/bin"), ("HOME", "/users/ada")];
        let mut owned = Vec::new();
        for key in PYTHON_ACTIVATION {
            owned.push((*key, "inherited"));
        }
        pairs.extend(owned.iter().copied());
        let host = host_from_entries(pairs);
        let waiting: std::collections::BTreeMap<_, _> =
            compose(&host, &ToolEnvironment::new(), &selection(false))
                .expect("composed")
                .into_iter()
                .collect();
        for key in PYTHON_ACTIVATION {
            assert!(!waiting.contains_key(*key), "{key}");
        }
        assert_eq!(
            waiting.get("PATH").map(String::as_str),
            Some("/guards/missing:/usr/bin")
        );
        let ready: std::collections::BTreeMap<_, _> =
            compose(&host, &ToolEnvironment::new(), &selection(true))
                .expect("composed")
                .into_iter()
                .collect();
        assert_eq!(
            ready.get("VIRTUAL_ENV").map(String::as_str),
            Some("/work/.venv")
        );
        assert!(!ready.contains_key("PYTHONPATH"));
        assert!(!ready.contains_key("CONDA_PREFIX"));
    }

    #[test]
    fn u14_non_unicode_path_fails_closed() {
        let host = super::closed_host();
        assert!(compose(&host, &ToolEnvironment::new(), &selection(true)).is_err());
    }
}
