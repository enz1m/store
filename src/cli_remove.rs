//! Headless Flatpak inspection and removal invoked by the Shell without opening Store's window.

use crate::{flatpak_args, services};
use serde_json::json;
use std::io::Write;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CliCommand {
    Inspect {
        app_id: String,
    },
    Remove {
        app_id: String,
        reviewed_ref: String,
        scope: services::InstallScope,
        delete_data: bool,
        close_running: bool,
    },
}

pub(crate) fn parse_args<I, S>(args: I) -> Result<Option<CliCommand>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let raw: Vec<String> = args.into_iter().map(|s| s.as_ref().to_owned()).collect();
    let Some(first) = raw.first().map(String::as_str) else {
        return Ok(None);
    };
    match first {
        "--inspect-flatpak" => {
            let mut rest = raw.iter().skip(1).map(String::as_str);
            let id = match rest.next() {
                Some("--") => rest.next(),
                other => other,
            };
            let Some(app_id) = id else {
                return Err("missing application ID".into());
            };
            if rest.next().is_some() {
                return Err("unexpected extra arguments".into());
            }
            flatpak_args::validate_app_id(app_id)?;
            Ok(Some(CliCommand::Inspect {
                app_id: app_id.to_owned(),
            }))
        }
        "--remove-flatpak" => {
            let mut delete_data = false;
            let mut close_running = false;
            let mut reviewed_ref = None;
            let mut scope = None;
            let mut operands = Vec::new();
            let mut after_sep = false;
            for arg in raw.iter().skip(1).map(String::as_str) {
                if !after_sep && arg == "--" {
                    after_sep = true;
                    continue;
                }
                if !after_sep && arg == "--delete-data" {
                    delete_data = true;
                    continue;
                }
                if !after_sep && arg == "--close-running" {
                    close_running = true;
                    continue;
                }
                if !after_sep && let Some(value) = arg.strip_prefix("--ref=") {
                    reviewed_ref = Some(value.to_owned());
                    continue;
                }
                if !after_sep && let Some(value) = arg.strip_prefix("--scope=") {
                    scope = match value {
                        "user" => Some(services::InstallScope::User),
                        "system" => Some(services::InstallScope::System),
                        _ => return Err(format!("invalid scope: {value}")),
                    };
                    continue;
                }
                if !after_sep && arg.starts_with('-') {
                    return Err(format!("unknown option: {arg}"));
                }
                operands.push(arg);
            }
            if operands.len() != 1 {
                return Err("expected exactly one application ID".into());
            }
            let app_id = operands[0];
            flatpak_args::validate_app_id(app_id)?;
            Ok(Some(CliCommand::Remove {
                app_id: app_id.to_owned(),
                reviewed_ref: reviewed_ref.ok_or("Missing application ref")?,
                scope: scope.ok_or("Missing installation")?,
                delete_data,
                close_running,
            }))
        }
        _ => Ok(None),
    }
}

pub(crate) fn maybe_run() -> Option<i32> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&raw) {
        Ok(None) => None,
        Err(error) => {
            let _ = emit_json(
                &mut std::io::stdout(),
                &json!({"protocol": 1, "type": "error", "message": error}),
            );
            Some(2)
        }
        Ok(Some(cmd)) => {
            let program = services::default_flatpak_program();
            let executor = services::ProcessFlatpakExecutor::default();
            let mut out = std::io::stdout();
            let code = run_command(&cmd, &program, &executor, &mut out);
            Some(code)
        }
    }
}

fn emit_json(out: &mut dyn Write, value: &serde_json::Value) -> std::io::Result<()> {
    writeln!(out, "{value}")?;
    out.flush()
}

pub(crate) fn run_command(
    cmd: &CliCommand,
    program: &Path,
    executor: &dyn services::FlatpakExecutor,
    out: &mut dyn Write,
) -> i32 {
    match cmd {
        CliCommand::Inspect { app_id } => run_inspect(app_id, executor, out),
        CliCommand::Remove {
            app_id,
            scope,
            reviewed_ref,
            delete_data,
            close_running,
        } => run_remove(
            crate::removal::RemovalRequest {
                app_id,
                reviewed_ref,
                delete_data: *delete_data,
                close_running: *close_running,
            },
            scope,
            program,
            executor,
            out,
        ),
    }
}

fn run_inspect(app_id: &str, executor: &dyn services::FlatpakExecutor, out: &mut dyn Write) -> i32 {
    if let Err(error) = flatpak_args::validate_app_id(app_id) {
        let _ = emit_json(
            out,
            &json!({
                "protocol": 1,
                "installed": false,
                "running": false,
                "can_remove": false,
                "can_delete_data": false,
                "other_copy_remains": false,
                "system_copy_remains": false,
                "error": error,
            }),
        );
        return 1;
    }
    let installed = match services::list_installed_with_executor(false, executor) {
        Ok(entries) => entries,
        Err(error) => {
            let _ = emit_json(
                out,
                &json!({
                    "protocol": 1,
                    "installed": false,
                    "running": false,
                    "can_remove": false,
                    "can_delete_data": false,
                    "other_copy_remains": false,
                    "system_copy_remains": false,
                    "error": error,
                }),
            );
            return 1;
        }
    };
    let is_installed = installed.iter().any(|entry| entry.id == app_id);
    if !is_installed {
        let _ = emit_json(
            out,
            &json!({
                "protocol": 1,
                "installed": false,
                "running": false,
                "can_remove": false,
                "can_delete_data": false,
                "other_copy_remains": false,
                "system_copy_remains": false,
                "error": "This app is not installed.",
            }),
        );
        return 0;
    }
    let running = match is_flatpak_running(app_id, executor) {
        Ok(running) => running,
        Err(error) => {
            let _ = emit_json(
                out,
                &json!({
                    "protocol": 1,
                    "installed": true,
                    "running": false,
                    "can_remove": false,
                    "can_delete_data": false,
                    "other_copy_remains": false,
                    "system_copy_remains": false,
                    "error": error,
                }),
            );
            return 1;
        }
    };
    let scope = services::installed_scope_for(&installed, app_id);
    let other_copy_remains = services::other_copy_survives_removal_for(&installed, app_id, &scope);
    let auth = crate::removal::authorization(&installed, app_id, &scope);
    let reference = crate::removal::installed_ref(&installed, app_id, &scope);
    let refusal = auth.refusal().map(|r| r.reason).or_else(|| {
        reference
            .is_none()
            .then_some("Could not verify this installation. Try again.")
    });
    let scope_name = match &scope {
        services::InstallScope::User => "user",
        services::InstallScope::System => "system",
        services::InstallScope::Named(_) => "named",
        services::InstallScope::Unknown => "unknown",
    };
    let _ = emit_json(
        out,
        &json!({
            "protocol": 1,
            "installed": true,
            "running": running,
            "scope": scope_name,
            "ref": reference,
            "can_remove": refusal.is_none(),
            "can_delete_data": refusal.is_none() && !other_copy_remains,
            "other_copy_remains": other_copy_remains,
            "system_copy_remains": other_copy_remains,
            "refusal": refusal,
        }),
    );
    0
}

pub(crate) fn is_flatpak_running(
    app_id: &str,
    executor: &dyn services::FlatpakExecutor,
) -> Result<bool, String> {
    let args = ["ps".to_owned(), "--columns=application".to_owned()];
    let output = executor
        .execute(&args)
        .map_err(|_| "Could not check whether this app is running.".to_owned())?;
    Ok(output.lines().any(|line| line.trim() == app_id))
}

fn run_remove(
    request: crate::removal::RemovalRequest<'_>,
    target_scope: &services::InstallScope,
    program: &Path,
    executor: &dyn services::FlatpakExecutor,
    out: &mut dyn Write,
) -> i32 {
    let app_id = request.app_id;
    if let Err(error) = flatpak_args::validate_app_id(app_id) {
        let _ = emit_json(
            out,
            &json!({"protocol": 1, "type": "error", "message": error}),
        );
        return 1;
    }
    let mutation_scope = match target_scope.mutation() {
        services::Authorization::Allowed(scope) => scope,
        services::Authorization::Refused(refusal) => {
            let _ = emit_json(
                out,
                &json!({"protocol": 1, "type": "error", "message": refusal.reason}),
            );
            return 1;
        }
    };
    let _guard = match crate::removal::operation_guard(app_id) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = emit_json(out, &json!({"protocol":1,"type":"error","message":error}));
            return 1;
        }
    };
    let cancellation = services::OperationCancellation::default();
    let mut sink = |update: services::ProgressUpdate| {
        let _ = emit_json(
            out,
            &json!({
                "protocol": 1,
                "type": "progress",
                "progress": update.progress,
                "message": update.message,
            }),
        );
    };
    match crate::removal::uninstall(
        program,
        request,
        mutation_scope,
        executor,
        &cancellation,
        &mut sink,
    ) {
        Ok(note) => {
            let _ = emit_json(out, &json!({"protocol":1,"type":"done","note":note}));
            0
        }
        Err(error) => {
            let _ = emit_json(out, &json!({"protocol":1,"type":"error","message":error}));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeExecutor {
        installed: String,
        running: String,
    }

    impl services::FlatpakExecutor for FakeExecutor {
        fn execute(&self, args: &[String]) -> Result<String, String> {
            if args.first().map(String::as_str) == Some("ps") {
                Ok(self.running.clone())
            } else {
                Ok(self.installed.clone())
            }
        }
    }

    #[test]
    fn parses_cli_flags_and_rejects_invalid_ids() {
        assert_eq!(
            parse_args(["--inspect-flatpak", "org.example.App"]),
            Ok(Some(CliCommand::Inspect {
                app_id: "org.example.App".into()
            }))
        );
        assert_eq!(
            parse_args([
                "--remove-flatpak",
                "--scope=system",
                "--ref=app/org.example.App/x86_64/stable",
                "--delete-data",
                "--close-running",
                "--",
                "org.example.App"
            ]),
            Ok(Some(CliCommand::Remove {
                app_id: "org.example.App".into(),
                reviewed_ref: "app/org.example.App/x86_64/stable".into(),
                scope: services::InstallScope::System,
                delete_data: true,
                close_running: true,
            }))
        );
        assert!(parse_args(["--remove-flatpak", "--scope=other", "org.example.App"]).is_err());
        assert!(parse_args(["--remove-flatpak", ""]).is_err());
        assert!(parse_args(["--remove-flatpak", "../bad"]).is_err());
        assert_eq!(parse_args(["appstream://org.example.App"]), Ok(None));
    }

    #[test]
    fn inspect_and_remove_enforce_scope_dual_install_and_running_checks() {
        let dual_tsv = "org.example.App\tExample\t1.0\tstable\tflathub\t10 MB\tuser\tDesc\tx86_64\tabc\n\
                        org.example.App\tExample\t1.0\tstable\tflathub\t10 MB\tsystem\tDesc\tx86_64\tabc\n";
        let executor = FakeExecutor {
            installed: dual_tsv.into(),
            running: "org.example.App\n".into(),
        };
        let mut out = Vec::new();
        let code = run_command(
            &CliCommand::Inspect {
                app_id: "org.example.App".into(),
            },
            Path::new("/nonexistent"),
            &executor,
            &mut out,
        );
        assert_eq!(code, 0);
        let parsed: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(parsed["protocol"], 1);
        assert_eq!(parsed["installed"], true);
        assert_eq!(parsed["running"], true);
        assert_eq!(parsed["can_delete_data"], false);
        assert_eq!(parsed["other_copy_remains"], true);

        let mut branches = Vec::new();
        run_inspect(
            "org.example.App",
            &FakeExecutor {
                installed: format!("{dual_tsv}{}", dual_tsv.replace("stable", "beta")),
                running: String::new(),
            },
            &mut branches,
        );
        let response: serde_json::Value = serde_json::from_slice(&branches).unwrap();
        assert_eq!(response["can_remove"], false);
        assert_eq!(response["refusal"], crate::removal::MULTIPLE.reason);

        // Removing user copy when only system copy exists must be refused.
        let system_only = FakeExecutor {
            installed:
                "org.example.App\tExample\t1.0\tstable\tflathub\t10 MB\tsystem\tDesc\tx86_64\tabc\n"
                    .into(),
            running: String::new(),
        };
        let mut mismatch_out = Vec::new();
        let mismatch_code = run_command(
            &CliCommand::Remove {
                app_id: "org.example.App".into(),
                reviewed_ref: "app/org.example.App/x86_64/stable".into(),
                scope: services::InstallScope::User,
                delete_data: false,
                close_running: false,
            },
            Path::new("/nonexistent"),
            &system_only,
            &mut mismatch_out,
        );
        assert_eq!(mismatch_code, 1);
        let mismatch: serde_json::Value = serde_json::from_slice(&mismatch_out).unwrap();
        assert!(
            mismatch["message"]
                .as_str()
                .unwrap()
                .contains("installation changed")
        );

        // Running app without --close-running must be refused.
        let running_only = FakeExecutor {
            installed:
                "org.example.App\tExample\t1.0\tstable\tflathub\t10 MB\tuser\tDesc\tx86_64\tabc\n"
                    .into(),
            running: "org.example.App\n".into(),
        };
        let mut run_out = Vec::new();
        let run_code = run_command(
            &CliCommand::Remove {
                app_id: "org.example.App".into(),
                reviewed_ref: "app/org.example.App/x86_64/stable".into(),
                scope: services::InstallScope::User,
                delete_data: false,
                close_running: false,
            },
            Path::new("/nonexistent"),
            &running_only,
            &mut run_out,
        );
        assert_eq!(run_code, 1);
        let run_err: serde_json::Value = serde_json::from_slice(&run_out).unwrap();
        assert!(run_err["message"].as_str().unwrap().contains("running"));
    }
}
