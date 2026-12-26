//! Regression coverage ensuring external Flatpak IDs never become options.

use crate::services::{self, FlatpakExecutor};
use std::sync::Mutex;

#[derive(Default)]
struct ParsingExecutor {
    calls: Mutex<Vec<Vec<String>>>,
    global_reset: Mutex<bool>,
}

impl FlatpakExecutor for ParsingExecutor {
    fn execute(&self, args: &[String]) -> Result<String, String> {
        self.calls.lock().unwrap().push(args.to_vec());

        let mut after_boundary = false;
        let mut reset = false;
        let mut operands = 0;
        for argument in args.iter().skip(1) {
            if !after_boundary && argument == "--" {
                after_boundary = true;
            } else if !after_boundary && argument == "--reset" {
                reset = true;
            } else if after_boundary || !argument.starts_with('-') {
                operands += 1;
            }
        }
        if args.first().is_some_and(|arg| arg == "override") && reset && operands == 0 {
            *self.global_reset.lock().unwrap() = true;
            return Err("fake Flatpak observed a global reset".into());
        }
        if operands > 0 && !args.iter().any(|argument| argument == "--") {
            return Err("fake Flatpak interpreted an unbounded operand".into());
        }
        Ok("[Context]\nshared=network;\n".into())
    }
}

#[test]
fn every_flatpak_effect_boundary_rejects_invalid_app_id_before_execution() {
    let executor = ParsingExecutor::default();
    assert!(services::read_permissions_with_executor(&executor, "--reset", None).is_err());
    assert!(services::read_overrides_with_executor(&executor, "--reset").is_err());
    assert!(
        services::apply_permission_override_with(&executor, "--reset", "network", true).is_err()
    );
    assert!(services::reset_permission_overrides_with(&executor, "--reset").is_err());
    assert!(
        services::add_remote_with(
            &executor,
            "--system",
            "https://example.org/repo",
            services::MutationScope::USER
        )
        .is_err()
    );
    assert!(services::remove_remote_with(&executor, "--system").is_err());
    assert!(executor.calls.lock().unwrap().is_empty());

    let cancellation = services::OperationCancellation::default();
    let mut sink = |_| {};
    let never_spawn = std::path::Path::new("/definitely/not/a/flatpak-executor");
    let invalid = Err("invalid Flatpak application ID".to_owned());
    // Apply the operand screen to both installation scopes; only user scope is mutable here.
    let scope = services::MutationScope::USER;
    assert_eq!(
        services::launch_installed_with(
            never_spawn,
            "--reset",
            &services::InstallScope::User,
            &cancellation
        )
        .map(|_| ()),
        invalid
    );

    assert_eq!(
        services::install_streaming(never_spawn, "--reset", scope, &cancellation, &mut sink),
        invalid
    );
    assert_eq!(
        services::update_streaming(
            never_spawn,
            Some("--reset"),
            scope,
            &cancellation,
            &mut sink
        ),
        invalid
    );
    assert_eq!(
        services::uninstall_streaming(
            never_spawn,
            "--reset",
            "--reset",
            scope,
            false,
            &cancellation,
            &mut sink
        ),
        invalid
    );
    assert_eq!(
        services::uninstall_streaming(
            never_spawn,
            "--reset",
            "--reset",
            scope,
            true,
            &cancellation,
            &mut sink
        ),
        invalid
    );
}
