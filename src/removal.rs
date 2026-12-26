use crate::{cli_remove::is_flatpak_running, flatpak_args, services};
use services::{FlatpakExecutor, MutationScope, OperationCancellation, ProgressSink};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const UNKNOWN: &str = "Could not check the app’s windows. Close the app and try again.";
const OPEN: &str = "This app is still running. Close it and try again.";
const CHANGED: &str = "The installation changed. Try again.";

fn control(args: &[&str]) -> Result<Vec<u8>, String> {
    let path = std::env::var_os("ENZUI_HYPR_CONTROL_BIN").unwrap_or_else(|| {
        "/usr/lib/enzimos-desktop/compositor/hyprland-current-build/hyprctl/enzimos-hyprctl".into()
    });
    let output = std::process::Command::new("/usr/bin/timeout")
        .args(["--kill-after=1s", "2s"])
        .arg(path)
        .args(args)
        .output()
        .map_err(|_| UNKNOWN)?;
    if !output.status.success() {
        return Err(UNKNOWN.into());
    }
    Ok(output.stdout)
}

pub(crate) const MULTIPLE: services::Refusal = services::Refusal {
    label: "Multiple versions installed",
    reason: "More than one version of this app is installed. Choose a version in Flatpak to remove it.",
};

pub(crate) fn authorization(
    entries: &[services::AppEntry],
    id: &str,
    scope: &services::InstallScope,
) -> services::Authorization {
    if entries
        .iter()
        .filter(|e| e.id == id && &e.install_scope == scope)
        .nth(1)
        .is_some()
    {
        services::Authorization::Refused(MULTIPLE)
    } else {
        scope.mutation()
    }
}

fn active_path(scope: &services::InstallScope, reference: &str) -> Option<std::path::PathBuf> {
    let root = match scope {
        services::InstallScope::User => std::env::var_os("FLATPAK_USER_DIR")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let data = std::env::var_os("XDG_DATA_HOME")
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share"))
                    })?;
                Some(data.join("flatpak"))
            })?,
        services::InstallScope::System => "/var/lib/flatpak".into(),
        _ => return None,
    };
    root.is_absolute()
        .then(|| root.join(reference).join("active"))
}

fn windows(id: &str, deployment: &Path) -> Result<Vec<(String, u64)>, String> {
    let clients: Vec<serde_json::Value> =
        serde_json::from_slice(&control(&["-j", "clients"])?).map_err(|_| UNKNOWN)?;
    let mut found = Vec::new();
    for client in clients {
        let pid = client["pid"].as_u64().ok_or(UNKNOWN)?;
        let Some(class) = client["class"].as_str() else {
            continue;
        };
        if class != id
            && !(id == "dev.enzim.Browser" && class.starts_with("dev.enzim.Browser.WebApp."))
        {
            continue;
        }
        let info = std::fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info"))
            .map_err(|_| UNKNOWN)?;
        if !info.starts_with(&format!("[Application]\nname={id}\n"))
            || info
                .lines()
                .find_map(|line| line.strip_prefix("app-path="))
                .map(Path::new)
                != Some(deployment)
        {
            return Err(UNKNOWN.into());
        }
        let addr = client["address"].as_str().ok_or(UNKNOWN)?;
        if !addr
            .strip_prefix("0x")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(UNKNOWN.into());
        }
        found.push((addr.to_owned(), pid));
    }
    Ok(found)
}

fn stop(id: &str, deployment: &Path, executor: &dyn FlatpakExecutor) -> Result<(), String> {
    for (address, pid) in windows(id, deployment)? {
        let lua = format!(
            r#"local w=hl.get_window("address:{address}"); if w and w.pid=={pid} then hl.dispatch(hl.dsp.window.close({{window=w}})) end"#
        );
        control(&["eval", &lua])?;
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        std::thread::sleep(Duration::from_millis(150));
        // Let background work finish without forcing the sandbox to exit.
        if windows(id, deployment)?.is_empty() && !is_flatpak_running(id, executor)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(OPEN.into());
        }
    }
}

// The GUI and Search helper run in separate processes. An abstract socket
// releases its name even when the worker exits during a transaction.
pub(crate) fn operation_guard(id: &str) -> Result<std::os::unix::net::UnixDatagram, String> {
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        os::{
            linux::net::SocketAddrExt,
            unix::net::{SocketAddr, UnixDatagram},
        },
    };
    let mut hash = DefaultHasher::new();
    id.hash(&mut hash);
    let name = format!(
        "dev.enzim.Store.{}.{:x}",
        rustix::process::getuid().as_raw(),
        hash.finish()
    );
    let addr = SocketAddr::from_abstract_name(name.as_bytes()).map_err(|e| e.to_string())?;
    UnixDatagram::bind_addr(&addr)
        .map_err(|_| "Another operation is in progress for this app. Try again.".to_string())
}

pub(crate) fn installed_ref(
    entries: &[services::AppEntry],
    id: &str,
    scope: &services::InstallScope,
) -> Option<String> {
    let mut rows = entries
        .iter()
        .filter(|e| e.id == id && &e.install_scope == scope);
    let entry = rows.next()?;
    if rows.next().is_some()
        || [&entry.deployed_arch, &entry.branch].iter().any(|part| {
            part.is_empty()
                || matches!(part.as_str(), "." | "..")
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
    {
        return None;
    }
    flatpak_args::validate_app_id(id).ok()?;
    let reference = format!("app/{id}/{}/{}", entry.deployed_arch, entry.branch);
    // Keep the snapshot opaque across the dialog. Only the ref goes to Flatpak.
    use std::os::unix::fs::MetadataExt;
    let active = active_path(scope, &reference)?;
    let Ok(meta) = active.metadata() else {
        return cfg!(test).then_some(reference);
    };
    Some(format!(
        "{reference}@{}:{}:{}:{}:{}",
        entry.deployed_commit,
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec()
    ))
}

pub(crate) struct RemovalRequest<'a> {
    pub app_id: &'a str,
    pub reviewed_ref: &'a str,
    pub delete_data: bool,
    pub close_running: bool,
}

pub(crate) fn uninstall(
    program: &Path,
    request: RemovalRequest<'_>,
    scope: MutationScope,
    executor: &dyn FlatpakExecutor,
    cancellation: &OperationCancellation,
    sink: ProgressSink<'_>,
) -> Result<Option<String>, String> {
    let RemovalRequest {
        app_id: id,
        reviewed_ref,
        delete_data: delete,
        close_running: close,
    } = request;
    flatpak_args::validate_app_id(id)?;
    let target = scope.installation();
    let check = || {
        let installed = services::list_installed_with_executor(false, executor)?;
        if installed_ref(&installed, id, &target).as_deref() != Some(reviewed_ref)
            || (delete
                && installed
                    .iter()
                    .any(|e| e.id == id && e.install_scope != target))
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    };
    check()?;
    let reference = reviewed_ref
        .split_once('@')
        .map_or(reviewed_ref, |(r, _)| r);
    if is_flatpak_running(id, executor)? {
        if !close {
            return Err(OPEN.into());
        }
        let deployment = active_path(&target, reference)
            .ok_or(UNKNOWN)?
            .canonicalize()
            .map_err(|_| UNKNOWN)?
            .join("files");
        let deployment = deployment.as_path();
        stop(id, deployment, executor)?;
        check()?;
        if !windows(id, deployment)?.is_empty() || is_flatpak_running(id, executor)? {
            return Err(OPEN.into());
        }
    }
    match services::uninstall_streaming(program, id, reference, scope, delete, cancellation, sink) {
        Ok(()) => Ok(None),
        Err(error)
            if services::list_installed_with_executor(false, executor).is_ok_and(|list| {
                !list.iter().any(|e| e.id == id && e.install_scope == target)
            }) =>
        {
            Ok(Some(format!(
                "App removed. Cleanup did not finish. {error}"
            )))
        }
        Err(error) => Err(error),
    }
}
