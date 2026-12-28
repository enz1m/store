//! Shared checked permission authority for installed app policies.
use super::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Default)]
pub(crate) struct NativePermissionRunner {
    snapshots: Mutex<HashMap<String, Value>>,
}

impl NativePermissionRunner {
    fn write(
        &self,
        app_id: &str,
        change: Option<Value>,
        cancellation: OperationCancellation,
    ) -> Result<(), String> {
        // Consume the shown snapshot before a write. Concurrent clicks cannot
        // silently rebase onto a policy the user has not seen.
        let snapshot = self
            .snapshots
            .lock()
            .map_err(|_| "Permission state unavailable")?
            .remove(app_id)
            .ok_or("Permission policy must be reviewed again")?;
        let token = snapshot["review_token"]
            .as_str()
            .ok_or("Invalid policy identity")?;
        let mut request = match change {
            Some(change) => json!({"method":"toggle","change":change}),
            None => json!({"method":"apply","changes":[],"reset":true}),
        };
        request["schema_version"] = json!(1);
        request["subject"] = snapshot["subject"].clone();
        request["review_token"] = json!(token);
        let result = install_review::request(request, Duration::from_secs(20), &cancellation)?;
        if result["status"] == "applied" || result["status"] == "unchanged" {
            return Ok(());
        }
        Err("Permission write readback unavailable; review current policy before retrying".into())
    }
}

impl PermissionOverrideRunner for NativePermissionRunner {
    fn read(
        &self,
        app_id: &str,
        scope: &str,
        cancellation: OperationCancellation,
    ) -> PermissionTogglesOutcome {
        let result = install_review::request(
            json!({"schema_version":1,"method":"inspect",
            "subject":{"app_id":app_id,"scope":scope}}),
            Duration::from_secs(20),
            &cancellation,
        );
        let Ok(snapshot) = result else {
            return PermissionTogglesOutcome::Unavailable;
        };
        if snapshot["subject"]["app_id"] != app_id || snapshot["subject"]["scope"] != scope {
            return PermissionTogglesOutcome::Unavailable;
        }
        let Ok(toggles) = snapshot_toggles(&snapshot) else {
            return PermissionTogglesOutcome::Unavailable;
        };
        let Ok(mut cache) = self.snapshots.lock() else {
            return PermissionTogglesOutcome::Unavailable;
        };
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(app_id.into(), snapshot.clone());
        PermissionTogglesOutcome::ReadyPolicy {
            toggles,
            snapshot: Box::new(snapshot),
        }
    }
    fn apply(&self, app_id: &str, key: &str, enable: bool) -> Result<(), String> {
        self.apply_cancellable(app_id, key, enable, OperationCancellation::default())
    }
    fn apply_cancellable(
        &self,
        app_id: &str,
        key: &str,
        enable: bool,
        cancellation: OperationCancellation,
    ) -> Result<(), String> {
        let (category, value) = match key {
            "network" => ("shared", "network"),
            "home" => ("filesystems", "home"),
            "host" => ("filesystems", "host"),
            "wayland" => ("sockets", "wayland"),
            "x11" => ("sockets", "x11"),
            "pulseaudio" => ("sockets", "pulseaudio"),
            "all" => ("devices", "all"),
            _ => key.split_once(':').ok_or("Unknown permission control")?,
        };
        let change = json!({"category":category,"value":value,"allow":enable});
        self.write(app_id, Some(change), cancellation)
    }
    fn reset(&self, app_id: &str) -> Result<(), String> {
        self.reset_cancellable(app_id, OperationCancellation::default())
    }
    fn reset_cancellable(
        &self,
        app_id: &str,
        cancellation: OperationCancellation,
    ) -> Result<(), String> {
        self.write(app_id, None, cancellation)
    }
    fn checked_policy(&self) -> bool {
        true
    }
}

fn snapshot_toggles(snapshot: &Value) -> Result<Vec<PermissionToggle>, String> {
    if snapshot["schema_version"] != 1
        || !snapshot["flatpak_computed_context"].is_object()
        || !snapshot["metadata"].is_object()
        || snapshot["review_token"].as_str().is_none()
        || snapshot["writable"] != true
    {
        return Err("Incomplete shared permission snapshot".into());
    }
    for context in [&snapshot["metadata"], &snapshot["flatpak_computed_context"]] {
        for (group, entries) in context.as_object().ok_or("Invalid context")? {
            if group.contains(['\r', '\n', ']']) {
                return Err("Invalid group name".into());
            }
            for (key, value) in entries.as_object().ok_or("Invalid policy group")? {
                if key.contains(['\r', '\n', '='])
                    || value.as_str().is_none_or(|v| v.contains(['\r', '\n']))
                {
                    return Err("Unsupported policy value".into());
                }
            }
        }
    }
    let declared: std::collections::HashSet<_> = crate::install_consent::permission_rows(
        &Permissions::from(&snapshot["metadata"]),
        "",
        &Default::default(),
    )
    .iter()
    .map(identity)
    .collect();
    let mut toggles = Vec::new();
    for row in installed_rows(snapshot) {
        if !row.blockable {
            continue;
        }
        let key = row.key();
        let common = COMMON_TOGGLES.iter().find(|t| t.0 == key);
        toggles.push(PermissionToggle {
            app_default: declared.contains(&identity(&row)),
            enabled: !row.blocked,
            key,
            label: row.title,
            category: common.map_or(row.category, |t| t.2.into()),
        });
    }
    Ok(toggles)
}

fn identity(row: &crate::install_consent::Restriction) -> String {
    match row.category.as_str() {
        "session_bus" | "system_bus" => format!(
            "{}:{}",
            row.category,
            row.value.split('=').next().unwrap_or_default()
        ),
        _ => row.key(),
    }
}

pub(crate) fn installed_rows(snapshot: &Value) -> Vec<crate::install_consent::Restriction> {
    let app = snapshot["subject"]["app_id"].as_str().unwrap_or_default();
    let mut rows = Vec::new();
    let mut positions = HashMap::new();
    let mut merge = |context: &Value, effective: bool| {
        let mut permissions = Permissions::from(context);
        if let Some(unset) = context["Context"]["unset-environment"].as_str() {
            permissions.environment.retain(|pair| {
                !unset
                    .split(';')
                    .any(|name| pair.split_once(" = ").is_some_and(|(key, _)| key == name))
            });
        }
        for mut row in
            crate::install_consent::permission_rows(&permissions, app, &Default::default())
        {
            let identity = identity(&row);
            row.blocked = !effective;
            if let Some(&index) = positions.get(&identity) {
                rows[index] = row;
            } else {
                positions.insert(identity, rows.len());
                rows.push(row);
            }
        }
    };
    merge(&snapshot["metadata"], false);
    for source in snapshot["sources"].as_array().into_iter().flatten() {
        let policy = &source["policy"];
        merge(policy, false);
        let saved: serde_json::Map<_, _> = policy
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.strip_prefix("X-enzim ")?.to_owned(), v.clone())))
            .collect();
        if !saved.is_empty() {
            merge(&Value::Object(saved), false);
        }
    }
    merge(&snapshot["flatpak_computed_context"], true);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effective_access_replaces_declarations_and_keeps_denied_rows() {
        let snapshot = json!({
            "metadata":{"Context":{"filesystems":"xdg-documents:ro;home;"},"System Bus Policy":{"org.example.Service":"talk"}},
            "flatpak_computed_context":{"Context":{"filesystems":"xdg-documents;!home;","sockets":"ssh-auth;"},"System Bus Policy":{"org.example.Service":"own"}}
        });
        let rows = installed_rows(&snapshot);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].detail, crate::i18n::label("Read and write."));
        assert!(rows[1].blocked);
        assert_eq!(rows[2].value, "org.example.Service=own");
        assert!(rows[3].visible() && !rows[3].blocked);
    }
}
