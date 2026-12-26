// Launch is a handoff to an independent user service, not an installation worker.
pub(crate) fn launch_installed(
    app_id: &str,
    scope: &InstallScope,
    cancellation: &OperationCancellation,
) -> Result<(), String> {
    if !user_manager_running() {
        return launch_detached(app_id, scope);
    }
    launch_installed_with(
        Path::new("/usr/bin/systemd-run"),
        app_id,
        scope,
        cancellation,
    )
    .map(|_| ())
}

/// Whether a systemd user manager answers in this session: enzimOS on a phone has none (its Linux
/// side runs in a chroot without systemd), where `systemd-run --user` always failed and Open did
/// nothing.
fn user_manager_running() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

/// `flatpak run` started directly, in its own session so it outlives Store; a thread reaps it.
fn launch_detached(app_id: &str, scope: &InstallScope) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    crate::flatpak_args::validate_app_id(app_id)?;
    let scope = scope_flag(scope)?;
    let failure =
        || "Could not open this app. Refresh the installed apps and try again.".to_owned();
    let mut command = std::process::Command::new("/usr/bin/flatpak");
    command
        .args(["run", scope.as_str(), "--", app_id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    let mut child = command.spawn().map_err(|_| failure())?;
    let _ = std::thread::Builder::new()
        .name("store-launch-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

fn scope_flag(scope: &InstallScope) -> Result<String, String> {
    Ok(match scope {
        InstallScope::User => "--user".to_owned(),
        InstallScope::System => "--system".to_owned(),
        InstallScope::Named(name) => {
            crate::flatpak_args::validate_remote_name(name)?;
            format!("--installation={name}")
        }
        InstallScope::Unknown => {
            return Err("The app's installation is unknown. Refresh and try again.".into());
        }
    })
}
pub(crate) fn launch_installed_with(
    launcher: &Path,
    app_id: &str,
    scope: &InstallScope,
    cancellation: &OperationCancellation,
) -> Result<String, String> {
    crate::flatpak_args::validate_app_id(app_id)?;
    let scope = scope_flag(scope)?;
    let mut args: Vec<String> = [
        "--user",
        "--collect",
        "--quiet",
        "--service-type=exec",
        "--expand-environment=no",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    // Preserve the selected desktop when another session updates the user manager's environment.
    for key in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
    ] {
        if let Ok(value) = std::env::var(key) {
            args.push(format!("--setenv={key}={value}"));
        }
    }
    args.extend([
        "--".into(),
        "/usr/bin/flatpak".into(),
        "run".into(),
        scope,
        "--".into(),
        app_id.into(),
    ]);
    let failure =
        || "Could not open this app. Refresh the installed apps and try again.".to_owned();
    let executable = process::resolve_authority(launcher).map_err(|_| failure())?;
    let request = process::build_request(
        executable,
        &args,
        process_transport::StdinPolicy::Null,
        65536,
        8192,
        Duration::from_secs(15),
        process::FLATPAK_ENV_ALLOWLIST,
    )
    .map_err(|_| failure())?;
    let output = process::run_owned(request, cancellation).map_err(|_| failure())?;
    if !output.status.success() {
        return Err(failure());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}


pub(crate) fn launch_system_app(
    app_id: &str,
    cancellation: &OperationCancellation,
) -> Result<(), String> {
    crate::flatpak_args::validate_app_id(app_id)?;
    let desktop = format!("/usr/share/applications/{app_id}.desktop");
    // gio exits once the app has started, which must not take the app with it.
    let mut args: Vec<String> = [
        "--user",
        "--property=KillMode=process",
        "--collect",
        "--quiet",
        "--service-type=exec",
        "--expand-environment=no",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for key in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
    ] {
        if let Ok(value) = std::env::var(key) {
            args.push(format!("--setenv={key}={value}"));
        }
    }
    args.extend([
        "--".into(),
        "/usr/bin/gio".into(),
        "launch".into(),
        desktop,
    ]);
    let failure =
        || "Could not open this app. Refresh the installed apps and try again.".to_owned();
    let executable =
        process::resolve_authority(Path::new("/usr/bin/systemd-run")).map_err(|_| failure())?;
    let request = process::build_request(
        executable,
        &args,
        process_transport::StdinPolicy::Null,
        65536,
        8192,
        Duration::from_secs(15),
        process::FLATPAK_ENV_ALLOWLIST,
    )
    .map_err(|_| failure())?;
    let output = process::run_owned(request, cancellation).map_err(|_| failure())?;
    if !output.status.success() {
        return Err(failure());
    }
    Ok(())
}
