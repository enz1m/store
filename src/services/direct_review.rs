//! Permission review on systems without the enzimOS permission service.
//!
//! The app's Flatpak metadata is read from its repository before anything is
//! installed; an update compares it with the installed copy's metadata. The
//! resulting plan has the same `operations[].metadata` and
//! `permission_additions` shape as a permission-service plan, marked
//! `"direct": true`. Restrictions chosen in the review become a
//! `flatpak override --user` written only after the install or update succeeds.

use super::{FlatpakExecutor, OperationCancellation, ProcessFlatpakExecutor};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// Parse a Flatpak metadata keyfile into `{group: {key: value}}`.
///
/// Comments, blank lines and lines outside a group are skipped; a repeated
/// key keeps its last value, as GLib's keyfile parser does.
pub(crate) fn metadata_json(raw: &str) -> Value {
    let mut groups = Map::new();
    let mut group: Option<String> = None;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            groups
                .entry(name.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            group = Some(name.to_owned());
            continue;
        }
        let (Some(group), Some((key, value))) = (group.as_ref(), line.split_once('=')) else {
            continue;
        };
        if let Some(Value::Object(entries)) = groups.get_mut(group) {
            entries.insert(key.trim().to_owned(), json!(value.trim()));
        }
    }
    Value::Object(groups)
}

const CONTEXT_LISTS: [&str; 6] = [
    "shared",
    "sockets",
    "devices",
    "features",
    "filesystems",
    "persistent",
];

fn bus_level(policy: Option<&str>) -> Option<u8> {
    match policy {
        Some("none") => Some(0),
        Some("see") => Some(1),
        Some("talk") => Some(2),
        Some("own") => Some(3),
        _ => None,
    }
}

fn filesystem_mode(entry: &str) -> u8 {
    if entry.ends_with(":ro") {
        1
    } else if entry.ends_with(":create") {
        3
    } else {
        2
    }
}

fn filesystem_path(entry: &str) -> &str {
    if [":ro", ":rw", ":create"]
        .iter()
        .any(|mode| entry.ends_with(mode))
    {
        entry.rsplit_once(':').map_or(entry, |(path, _)| path)
    } else {
        entry
    }
}

fn group_keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default()
}

/// Declared access in `current` that `previous` did not have, in the
/// permission service's `{group, key, previous, requested}` form.
///
/// Equal or narrower declarations are not additions: a filesystem whose mode
/// is unchanged or reduced, a bus name whose policy level did not rise, and a
/// removed list entry. Anything that cannot be compared, such as an escaped
/// list or an unknown bus policy, is listed.
pub(crate) fn permission_additions(previous: &Value, current: &Value) -> Vec<Value> {
    let mut additions = Vec::new();
    for group in group_keys(previous).union(&group_keys(current)) {
        if group == "Application" || group == "Runtime" {
            continue;
        }
        let (values, old) = (&current[group.as_str()], &previous[group.as_str()]);
        for key in group_keys(old).union(&group_keys(values)) {
            let value = values.get(key.as_str()).and_then(Value::as_str);
            let before = old.get(key.as_str()).and_then(Value::as_str);
            if before == value {
                continue;
            }
            let list = group == "Context" && CONTEXT_LISTS.contains(&key.as_str());
            if list
                && !value.is_some_and(|v| v.contains('\\'))
                && !before.is_some_and(|b| b.contains('\\'))
            {
                let seen = before.unwrap_or("").split(';').collect::<BTreeSet<_>>();
                let wanted = value.unwrap_or("").split(';').collect::<Vec<_>>();
                let mut new = wanted
                    .iter()
                    .filter(|entry| {
                        !entry.is_empty() && !entry.starts_with('!') && !seen.contains(*entry)
                    })
                    .map(|entry| (*entry).to_owned())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>();
                if key == "filesystems" {
                    new.retain(|entry| {
                        !seen.iter().any(|old| {
                            !old.starts_with('!')
                                && filesystem_path(entry) == filesystem_path(old)
                                && filesystem_mode(entry) <= filesystem_mode(old)
                        })
                    });
                }
                new.extend(
                    seen.iter()
                        .filter(|entry| entry.starts_with('!') && !wanted.contains(entry))
                        .map(|entry| format!("Removed restriction {entry}")),
                );
                if !new.is_empty() {
                    additions.push(json!({"group": group, "key": key, "previous": before, "requested": new.join(";")}));
                }
                continue;
            }
            let value = if list {
                Some(value.unwrap_or(""))
            } else {
                value
            };
            let bus = group == "Session Bus Policy" || group == "System Bus Policy";
            // An absent bus name has no access, like an explicit `none`.
            let level = |policy: Option<&str>| match policy {
                None => Some(0),
                policy => bus_level(policy),
            };
            if bus
                && matches!((level(value), level(before)), (Some(now), Some(then)) if now <= then)
            {
                continue;
            }
            additions
                .push(json!({"group": group, "key": key, "previous": before, "requested": value}));
        }
    }
    additions
}

/// The repository, installed copy and metadata a direct review describes.
pub(crate) struct DirectReviewRequest<'a> {
    pub app_id: &'a str,
    pub remote: &'a str,
    pub update: bool,
    /// The app is installed system-wide; its metadata is read from there.
    pub system: bool,
    /// The repository verifies signatures.
    pub gpg_verify: bool,
}

fn read(executor: &dyn FlatpakExecutor, args: Vec<String>) -> Result<String, String> {
    executor.execute(&args)
}

// Flatpak's arch grammar: ASCII letters, digits and underscores.
fn is_valid_arch(arch: &str) -> bool {
    !arch.is_empty()
        && arch
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

// Flatpak's branch grammar: no leading `.`, so `.` and `..` are never branches.
fn is_valid_branch(branch: &str) -> bool {
    let mut bytes = branch.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn app_ref(raw: &str, app_id: &str) -> Result<String, String> {
    let reference = raw.trim();
    let parts = reference.split('/').collect::<Vec<_>>();
    if parts.len() != 4
        || parts[0] != "app"
        || parts[1] != app_id
        || !is_valid_arch(parts[2])
        || !is_valid_branch(parts[3])
    {
        return Err(
            "The repository did not resolve this app. Installation has not started.".into(),
        );
    }
    Ok(reference.to_owned())
}

/// Build a review plan from repository metadata, read through `executor`.
///
/// # Errors
///
/// Returns a user-facing message when the app or its metadata cannot be read.
pub(crate) fn prepare_with(
    executor: &dyn FlatpakExecutor,
    request: &DirectReviewRequest<'_>,
) -> Result<Value, String> {
    let scope = if request.system { "--system" } else { "--user" };
    let remote_metadata = |reference: &str| {
        let mut args = crate::flatpak_args::FlatpakArgs::new("remote-info");
        args.options([scope, "--show-metadata"]);
        args.remote(request.remote)?;
        args.literal_operand(reference);
        let metadata = metadata_json(&read(executor, args.finish())?);
        if metadata["Application"]["name"].as_str() != Some(request.app_id) {
            return Err(super::install_review::reason_message(Some("invalid-data"))
                .expect("known review refusal")
                .to_owned());
        }
        Ok(metadata)
    };
    let remote = json!({"name": request.remote, "gpg_verify": request.gpg_verify});
    let identity = json!({"gpg_verify": request.gpg_verify});
    if !request.update {
        let mut args = crate::flatpak_args::FlatpakArgs::new("remote-info");
        args.options([scope, "--show-ref"]);
        args.remote(request.remote)?;
        args.app_id(request.app_id)?;
        let reference = app_ref(&read(executor, args.finish())?, request.app_id)?;
        let metadata = remote_metadata(&reference)?;
        return Ok(
            json!({"direct": true, "action": "install", "remote": remote,
            "operations": [{"type": "install", "ref": reference, "metadata": metadata, "remote_identity": identity}]}),
        );
    }
    let installed = |option: &str| {
        let mut args = crate::flatpak_args::FlatpakArgs::new("info");
        args.options([scope, option]);
        args.app_id(request.app_id)?;
        read(executor, args.finish())
    };
    let reference = app_ref(&installed("--show-ref")?, request.app_id)?;
    let previous = metadata_json(&installed("--show-metadata")?);
    let metadata = remote_metadata(&reference)?;
    let additions = permission_additions(&previous, &metadata);
    Ok(json!({"direct": true, "action": "update", "remote": remote,
        "installed": {"ref": reference},
        "operations": [{"type": "update", "ref": reference, "metadata": metadata, "remote_identity": identity}],
        "requires_consent": !additions.is_empty(), "permission_additions": additions}))
}

/// Build a review plan from the repository with the `flatpak` executable.
pub(crate) fn prepare(
    request: &DirectReviewRequest<'_>,
    cancellation: &OperationCancellation,
) -> Result<Value, String> {
    prepare_with(
        &ProcessFlatpakExecutor::cancellable(cancellation.clone()),
        request,
    )
}

/// Check that a direct plan names the requested app and carries its metadata.
///
/// # Errors
///
/// Returns a user-facing message for a plan that cannot be reviewed.
pub(crate) fn validate_plan(plan: &Value, app_id: &str, remote: &str) -> Result<(), String> {
    let names_app = plan["operations"].as_array().is_some_and(|operations| {
        operations.len() == 1
            && operations[0]["ref"]
                .as_str()
                .is_some_and(|reference| reference.starts_with(&format!("app/{app_id}/")))
            && operations[0]["metadata"].is_object()
    });
    let update = plan["action"] == "update";
    if plan["direct"] != true
        || plan["remote"]["name"] != remote
        || !names_app
        || (update
            && (!plan["requires_consent"].is_boolean() || !plan["permission_additions"].is_array()))
    {
        return Err("Permission review does not contain the requested app".into());
    }
    Ok(())
}

fn override_option(category: &str) -> Option<&'static str> {
    Some(match category {
        "shared" => "--unshare",
        "sockets" => "--nosocket",
        "devices" => "--nodevice",
        "features" => "--disallow",
        "filesystems" => "--nofilesystem",
        "session_bus" => "--no-talk-name",
        "system_bus" => "--system-no-talk-name",
        "environment" => "--unset-env",
        _ => return None,
    })
}

/// The `flatpak override --user` arguments that apply reviewed restrictions,
/// or `None` when nothing was restricted.
///
/// # Errors
///
/// Refuses an unknown category, a grant (`allow` other than `false`) and an
/// empty value or one with control characters.
pub(crate) fn override_args(
    app_id: &str,
    changes: &[Value],
) -> Result<Option<Vec<String>>, String> {
    if changes.is_empty() {
        return Ok(None);
    }
    let mut args = crate::flatpak_args::FlatpakArgs::new("override");
    args.options(["--user"]);
    for change in changes {
        let option = change["category"]
            .as_str()
            .and_then(override_option)
            .filter(|_| change["allow"] == false)
            .ok_or("Unsupported permission restriction")?;
        let value = change["value"].as_str().unwrap_or("");
        // Bus restrictions are stored as `name=talk` or `name=own`.
        let value = if option.ends_with("talk-name") {
            value.split_once('=').map_or(value, |(name, _)| name)
        } else {
            value
        };
        if value.is_empty()
            || value.len() > 4096
            || value.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err("Invalid permission restriction".into());
        }
        args.option_with_value(option, value);
    }
    args.app_id(app_id)?;
    Ok(Some(args.finish()))
}

/// Recheck the approved metadata immediately before deploying the reviewed ref,
/// then apply any chosen permission restrictions only after deployment succeeds.
pub(crate) fn deploy(
    program: &Path,
    review: &super::install_review::ReviewedInstall,
    scope: super::MutationScope,
    cancellation: &OperationCancellation,
    sink: super::ProgressSink<'_>,
) -> Result<(), String> {
    let plan = review
        .direct_plan
        .as_ref()
        .ok_or("Permission review is missing")?;
    let operation = &plan["operations"][0];
    let reference = app_ref(operation["ref"].as_str().unwrap_or(""), &review.app_id)?;
    let restrictions = override_args(&review.app_id, &review.changes)?;
    let mut args = crate::flatpak_args::FlatpakArgs::new("remote-info");
    args.options([scope.option(), "--show-metadata"]);
    args.remote(&review.remote)?;
    args.literal_operand(&reference);
    let executor = ProcessFlatpakExecutor {
        program: program.to_owned(),
        cancellation: cancellation.clone(),
    };
    if metadata_json(&executor.execute(&args.finish())?) != operation["metadata"] {
        return Err(super::install_review::reason_message(Some("review-stale"))
            .expect("known review refusal")
            .to_owned());
    }
    let mut args =
        crate::flatpak_args::FlatpakArgs::new(if review.update { "update" } else { "install" });
    args.options([scope.option(), "-y"]);
    if !review.update {
        args.remote(&review.remote)?;
    }
    args.literal_operand(&reference);
    super::run_flatpak_streaming(program, &args.finish(), &review.app_id, cancellation, sink)?;
    if let Some(override_args) = restrictions {
        // Apply approved restrictions only after deployment succeeds so a
        // failed or cancelled attempt never leaks overrides or alters overrides
        // the user already configured. Use a fresh token so a late cancel edge
        // cannot leave a newly deployed app without its chosen restrictions.
        apply_restriction_args(program, &override_args, &OperationCancellation::default())?;
    }
    Ok(())
}

fn apply_restriction_args(
    program: &Path,
    args: &[String],
    cancellation: &OperationCancellation,
) -> Result<(), String> {
    let output = super::run_bounded_flatpak(
        program,
        args,
        super::ShortReadLimits::for_args(args),
        cancellation,
    )?;
    if !output.status.success() {
        return Err(super::FlatpakCommandFailure::from_stderr_bytes(
            args,
            output.status,
            &output.stderr,
        )
        .message());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn app_ref_accepts_flatpak_refs_and_refuses_traversal_and_mismatch() {
        let id = "io.gitlab.librewolf-community";
        for good in [
            "app/io.gitlab.librewolf-community/x86_64/stable\n",
            "app/io.gitlab.librewolf-community/aarch64/23.08-beta",
        ] {
            assert_eq!(app_ref(good, id).as_deref(), Ok(good.trim()));
        }
        for bad in [
            "app/io.gitlab.librewolf-community/x86_64/..",
            "app/io.gitlab.librewolf-community/x86_64/.hidden",
            "app/io.gitlab.librewolf-community/x86-64/stable",
            "app/io.gitlab.librewolf-community/x86_64/",
            "app/io.gitlab.librewolf-community/x86_64/stable/extra",
            "runtime/io.gitlab.librewolf-community/x86_64/stable",
            "app/io.gitlab.librewolf/x86_64/stable",
            "app/io.gitlab.librewolf-community/x86_64/stäble",
        ] {
            assert!(app_ref(bad, id).is_err(), "{bad}");
        }
    }

    struct Fake {
        replies: Vec<(Vec<&'static str>, Result<&'static str, &'static str>)>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl FlatpakExecutor for Fake {
        fn execute(&self, args: &[String]) -> Result<String, String> {
            self.calls.lock().unwrap().push(args.to_vec());
            self.replies
                .iter()
                .find(|(expected, _)| expected.iter().copied().eq(args.iter().map(String::as_str)))
                .map(|(_, reply)| reply.map(str::to_owned).map_err(str::to_owned))
                .unwrap_or_else(|| Err(format!("unexpected {args:?}")))
        }
    }

    const OLD: &str = "[Application]\nname=org.test.App\nruntime=org.test.Platform/x86_64/1\n\n[Context]\nshared=network;\nsockets=wayland;\nfilesystems=home;xdg-download:ro;\n\n[Session Bus Policy]\norg.test.Service=see\n";
    const NEW: &str = "[Application]\nname=org.test.App\nruntime=org.test.Platform/x86_64/2\n\n[Context]\nshared=network;\nsockets=wayland;pulseaudio;\nfilesystems=home:ro;xdg-download;\ndevices=all;\n\n[Session Bus Policy]\norg.test.Service=talk\norg.test.Quiet=see\n\n[Environment]\nGTK_THEME=Adwaita\n";

    #[test]
    fn metadata_keyfile_becomes_groups_of_keys() {
        let metadata = metadata_json(
            "# comment\nstray=1\n[Context]\nshared = network;ipc;\nfilesystems=home;\n\n[Environment]\nA=b=c\n[Empty]\n",
        );
        assert_eq!(
            metadata,
            json!({"Context": {"shared": "network;ipc;", "filesystems": "home;"},
                "Environment": {"A": "b=c"}, "Empty": {}})
        );
    }

    #[test]
    fn an_update_lists_only_access_the_installed_version_lacked() {
        let additions = permission_additions(&metadata_json(OLD), &metadata_json(NEW));
        let summary = additions
            .iter()
            .map(|change| {
                format!(
                    "{}/{}={}",
                    change["group"].as_str().unwrap(),
                    change["key"].as_str().unwrap(),
                    change["requested"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            [
                "Context/devices=all",
                "Context/filesystems=xdg-download",
                "Context/sockets=pulseaudio",
                "Environment/GTK_THEME=Adwaita",
                "Session Bus Policy/org.test.Quiet=see",
                "Session Bus Policy/org.test.Service=talk",
            ]
        );
    }

    #[test]
    fn narrower_or_equal_declarations_are_not_additions() {
        assert!(permission_additions(&metadata_json(NEW), &metadata_json(NEW)).is_empty());
        let narrowed = permission_additions(&metadata_json(NEW), &metadata_json(OLD));
        assert_eq!(
            narrowed
                .iter()
                .map(|change| change["key"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["filesystems", "GTK_THEME"],
            "home:ro widens to home, and an unset variable is listed; {narrowed:?}"
        );
        let unrestricted = permission_additions(
            &metadata_json("[Context]\nfilesystems=!home;\n"),
            &metadata_json("[Context]\nfilesystems=\n"),
        );
        assert_eq!(
            unrestricted[0]["requested"],
            json!("Removed restriction !home")
        );
    }

    #[test]
    fn an_install_review_reads_the_resolved_ref_before_anything_is_installed() {
        let fake = Fake {
            replies: vec![
                (
                    vec![
                        "remote-info",
                        "--user",
                        "--show-ref",
                        "--",
                        "fixture",
                        "org.test.App",
                    ],
                    Ok("app/org.test.App/x86_64/stable\n"),
                ),
                (
                    vec![
                        "remote-info",
                        "--user",
                        "--show-metadata",
                        "--",
                        "fixture",
                        "app/org.test.App/x86_64/stable",
                    ],
                    Ok(NEW),
                ),
            ],
            calls: Mutex::default(),
        };
        let plan = prepare_with(
            &fake,
            &DirectReviewRequest {
                app_id: "org.test.App",
                remote: "fixture",
                update: false,
                system: false,
                gpg_verify: false,
            },
        )
        .unwrap();
        assert!(validate_plan(&plan, "org.test.App", "fixture").is_ok());
        assert_eq!(
            plan["operations"][0]["metadata"]["Context"]["devices"],
            "all;"
        );
        assert_eq!(plan["remote"]["gpg_verify"], false);
        assert!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .all(|args| args[0] == "remote-info")
        );
    }

    #[test]
    fn an_update_review_compares_installed_and_repository_metadata() {
        let fake = Fake {
            replies: vec![
                (
                    vec!["info", "--user", "--show-ref", "--", "org.test.App"],
                    Ok("app/org.test.App/x86_64/stable\n"),
                ),
                (
                    vec!["info", "--user", "--show-metadata", "--", "org.test.App"],
                    Ok(OLD),
                ),
                (
                    vec![
                        "remote-info",
                        "--user",
                        "--show-metadata",
                        "--",
                        "fixture",
                        "app/org.test.App/x86_64/stable",
                    ],
                    Ok(NEW),
                ),
            ],
            calls: Mutex::default(),
        };
        let plan = prepare_with(
            &fake,
            &DirectReviewRequest {
                app_id: "org.test.App",
                remote: "fixture",
                update: true,
                system: false,
                gpg_verify: true,
            },
        )
        .unwrap();
        assert!(validate_plan(&plan, "org.test.App", "fixture").is_ok());
        assert_eq!(plan["requires_consent"], true);
        assert_eq!(plan["permission_additions"].as_array().unwrap().len(), 6);
    }

    #[test]
    fn a_ref_for_another_app_is_refused() {
        let fake = Fake {
            replies: vec![(
                vec![
                    "remote-info",
                    "--user",
                    "--show-ref",
                    "--",
                    "fixture",
                    "org.test.App",
                ],
                Ok("app/org.other.App/x86_64/stable"),
            )],
            calls: Mutex::default(),
        };
        let request = DirectReviewRequest {
            app_id: "org.test.App",
            remote: "fixture",
            update: false,
            system: false,
            gpg_verify: true,
        };
        assert!(prepare_with(&fake, &request).is_err());
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn restrictions_become_one_user_override() {
        let changes = [
            json!({"category":"filesystems","value":"home","allow":false}),
            json!({"category":"devices","value":"all","allow":false}),
            json!({"category":"shared","value":"network","allow":false}),
            json!({"category":"sockets","value":"pulseaudio","allow":false}),
            json!({"category":"session_bus","value":"org.test.Service=talk","allow":false}),
            json!({"category":"system_bus","value":"org.test.System=own","allow":false}),
            json!({"category":"environment","value":"GTK_THEME","allow":false}),
            json!({"category":"features","value":"devel","allow":false}),
        ];
        assert_eq!(
            override_args("org.test.App", &changes).unwrap().unwrap(),
            [
                "override",
                "--user",
                "--nofilesystem=home",
                "--nodevice=all",
                "--unshare=network",
                "--nosocket=pulseaudio",
                "--no-talk-name=org.test.Service",
                "--system-no-talk-name=org.test.System",
                "--unset-env=GTK_THEME",
                "--disallow=devel",
                "--",
                "org.test.App",
            ]
        );
        assert_eq!(override_args("org.test.App", &[]).unwrap(), None);
        for refused in [
            json!({"category":"filesystems","value":"home","allow":true}),
            json!({"category":"persistent","value":".app","allow":false}),
            json!({"category":"filesystems","value":"","allow":false}),
            json!({"category":"filesystems","value":"a\nb","allow":false}),
        ] {
            assert!(
                override_args("org.test.App", std::slice::from_ref(&refused)).is_err(),
                "{refused}"
            );
        }
    }

    fn reviewed_direct_install(
        changes: Vec<Value>,
    ) -> super::super::install_review::ReviewedInstall {
        let metadata = metadata_json(OLD);
        super::super::install_review::ReviewedInstall {
            app_id: "org.test.App".into(),
            update: false,
            remote: "flathub".into(),
            target: Default::default(),
            token: String::new(),
            changes,
            system: false,
            direct_plan: Some(json!({
                "direct": true,
                "action": "install",
                "remote": {"name": "flathub", "gpg_verify": true},
                "operations": [{
                    "type": "install",
                    "ref": "app/org.test.App/x86_64/stable",
                    "metadata": metadata,
                    "remote_identity": {"gpg_verify": true},
                }],
            })),
        }
    }

    fn write_deploy_fixture(
        name: &str,
        install_body: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::test_scratch::path(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fixture dir");
        let log = dir.join("calls.log");
        let override_file = dir.join("org.test.App.override");
        std::fs::write(&override_file, "[Context]\ndevices=!all;\n")
            .expect("seed existing user override");
        let script = dir.join("fake-flatpak");
        let body = format!(
            "#!/bin/sh\n\
printf '%s\\n' \"$*\" >> '{log}'\n\
case \"$1\" in\n\
  remote-info)\n\
    cat <<'META'\n\
{OLD}META\n\
    exit 0\n\
    ;;\n\
  install)\n\
    {install_body}\n\
    ;;\n\
  override)\n\
    printf 'shared=!network;\\n' >> '{ovr}'\n\
    exit 0\n\
    ;;\n\
  *)\n\
    exit 1\n\
    ;;\n\
esac\n",
            log = log.display(),
            ovr = override_file.display(),
        );
        std::fs::write(&script, body).expect("write fake flatpak");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake flatpak");
        (script, log, override_file)
    }

    #[test]
    fn deploy_writes_restrictions_only_after_install_succeeds() {
        let (script, log, override_file) = write_deploy_fixture(
            "direct-review-order-ok",
            "printf 'Installing 1/1... 100%%\\n'; exit 0",
        );
        let review = reviewed_direct_install(vec![
            json!({"category":"shared","value":"network","allow":false}),
        ]);
        let cancel = OperationCancellation::default();
        let mut sink = |_| {};
        deploy(
            &script,
            &review,
            super::super::MutationScope::USER,
            &cancel,
            &mut sink,
        )
        .expect("deploy should succeed");

        let calls: Vec<String> = std::fs::read_to_string(&log)
            .expect("read call log")
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(calls.len(), 3, "calls: {calls:?}");
        assert!(calls[0].starts_with("remote-info "));
        assert!(calls[1].starts_with("install "));
        assert!(calls[2].starts_with("override --user --unshare=network -- org.test.App"));

        let ovr = std::fs::read_to_string(&override_file).expect("read override file");
        assert!(ovr.contains("devices=!all;"), "pre-existing override kept");
        assert!(ovr.contains("shared=!network;"), "chosen restriction saved");
    }

    #[test]
    fn deploy_skips_overrides_on_failed_install_and_preserves_existing() {
        let (script, log, override_file) = write_deploy_fixture(
            "direct-review-failed-install",
            "printf 'error: network unreachable\\n' >&2; exit 1",
        );
        let review = reviewed_direct_install(vec![
            json!({"category":"shared","value":"network","allow":false}),
        ]);
        let cancel = OperationCancellation::default();
        let mut sink = |_| {};
        assert!(
            deploy(
                &script,
                &review,
                super::super::MutationScope::USER,
                &cancel,
                &mut sink,
            )
            .is_err()
        );

        let calls = std::fs::read_to_string(&log).expect("read call log");
        assert!(
            !calls.lines().any(|line| line.starts_with("override ")),
            "failed install must never write overrides: {calls}"
        );
        assert_eq!(
            std::fs::read_to_string(&override_file).expect("read override file"),
            "[Context]\ndevices=!all;\n",
            "pre-existing user overrides must remain untouched"
        );
    }

    #[test]
    fn deploy_skips_overrides_on_cancelled_install_and_preserves_existing() {
        let (script, log, override_file) = write_deploy_fixture(
            "direct-review-cancelled-install",
            "printf 'Installing 1/1... 40%%\\n'; sleep 30; exit 0",
        );
        let review = reviewed_direct_install(vec![
            json!({"category":"shared","value":"network","allow":false}),
        ]);
        let cancel = OperationCancellation::default();
        let cancel_on_progress = cancel.clone();
        let mut sink = move |_| {
            cancel_on_progress.cancel();
        };
        assert!(
            deploy(
                &script,
                &review,
                super::super::MutationScope::USER,
                &cancel,
                &mut sink,
            )
            .is_err()
        );

        let calls = std::fs::read_to_string(&log).expect("read call log");
        assert!(
            !calls.lines().any(|line| line.starts_with("override ")),
            "cancelled install must never write overrides: {calls}"
        );
        assert_eq!(
            std::fs::read_to_string(&override_file).expect("read override file"),
            "[Context]\ndevices=!all;\n",
            "pre-existing user overrides must remain untouched"
        );
    }

    #[test]
    fn deploy_rejects_invalid_restrictions_before_install() {
        let (script, log, _) = write_deploy_fixture("direct-review-invalid-change", "exit 0");
        let review = reviewed_direct_install(vec![
            json!({"category":"shared","value":"network","allow":true}),
        ]);
        let cancel = OperationCancellation::default();
        let mut sink = |_| {};
        assert!(
            deploy(
                &script,
                &review,
                super::super::MutationScope::USER,
                &cancel,
                &mut sink,
            )
            .is_err()
        );
        assert!(
            !log.exists(),
            "invalid restriction must be rejected before invoking flatpak"
        );
    }
}
