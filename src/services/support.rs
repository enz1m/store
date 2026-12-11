//! Support state of apps, read from each remote's summary.
//!
//! Flatpak publishes end-of-life as the `eol` and `eol-rebase` summary
//! metadata of a ref. `flatpak remote-ls --all` prints them in its `options`
//! column as `eol=REASON` and `eol-rebase=REF`; without `--all` it omits
//! end-of-life refs entirely, so their absence would read as "not offered".

use super::{
    AppEntry, ENZIMOS_REPOSITORY, FLATHUB_REPOSITORY, FlatpakExecutor, InstallScope,
    OperationCancellation, ProcessFlatpakExecutor, RemoteInfo, fixture_enabled,
    matches_catalog_origin, parse_columns, run_flatpak,
};
use std::collections::HashMap;

/// What the configured remotes say about an app's support.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SupportState {
    /// No remote summary lists this ref, or its remote could not be read.
    #[default]
    Unknown,
    /// The remote lists the ref without an end-of-life marker.
    Supported,
    /// The remote marks the ref end-of-life, optionally naming the app that
    /// replaces it.
    EndOfLife { replacement: Option<String> },
}

impl SupportState {
    pub(crate) fn is_end_of_life(&self) -> bool {
        matches!(self, Self::EndOfLife { .. })
    }
}

/// End-of-life metadata of one listed ref.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RefSupport {
    end_of_life: bool,
    replacement: Option<String>,
}

/// The refs one remote of one installation lists, keyed by (id, arch, branch).
#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteSupport {
    scope: InstallScope,
    remote: String,
    catalog_origin: Option<&'static str>,
    refs: HashMap<(String, String, String), RefSupport>,
}

/// Support state of every app ref the configured remotes list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SupportIndex {
    default_arch: String,
    remotes: Vec<RemoteSupport>,
}

const COLUMNS: &str = "--columns=application,arch,branch,options";
const MAX_REFS_PER_REMOTE: usize = 20_000;

impl SupportIndex {
    /// The support state of an installed deployment or a catalogue entry.
    ///
    /// A deployment is looked up in exactly the remote and installation it
    /// came from. A catalogue entry is looked up in every remote serving its
    /// catalogue; one end-of-life marker is enough to report end of life.
    pub(crate) fn state_of(&self, entry: &AppEntry) -> SupportState {
        if entry.install_scope != InstallScope::Unknown && !entry.origin.is_empty() {
            let arch = if entry.deployed_arch.is_empty() {
                &self.default_arch
            } else {
                &entry.deployed_arch
            };
            return self
                .remotes
                .iter()
                .find(|remote| remote.scope == entry.install_scope && remote.remote == entry.origin)
                .map_or(SupportState::Unknown, |remote| {
                    remote.state_of(&entry.id, arch, &entry.branch)
                });
        }
        let branch = if entry.branch.is_empty() {
            "stable"
        } else {
            entry.branch.as_str()
        };
        let catalogue = if entry.from_enzimos {
            ENZIMOS_REPOSITORY.origin
        } else {
            entry.origin.as_str()
        };
        let mut state = SupportState::Unknown;
        for remote in self.remotes.iter().filter(|remote| {
            remote
                .catalog_origin
                .map_or(remote.remote == catalogue, |origin| origin == catalogue)
        }) {
            match remote.state_of(&entry.id, &self.default_arch, branch) {
                found @ SupportState::EndOfLife { .. } => return found,
                SupportState::Supported => state = SupportState::Supported,
                SupportState::Unknown => {}
            }
        }
        state
    }
}

impl RemoteSupport {
    fn state_of(&self, id: &str, arch: &str, branch: &str) -> SupportState {
        let key = (id.to_owned(), arch.to_owned(), branch.to_owned());
        match self.refs.get(&key) {
            None => SupportState::Unknown,
            // A rebase onto the same id moves branches; it names no other app.
            Some(found) if found.end_of_life => SupportState::EndOfLife {
                replacement: found.replacement.clone().filter(|other| other != id),
            },
            Some(_) => SupportState::Supported,
        }
    }
}

/// Read every enabled remote's app refs with their end-of-life metadata.
/// A remote that cannot be read is left out, so its apps stay Unknown.
pub(crate) fn read_support_index_cancellable(
    remotes: &[RemoteInfo],
    cancellation: OperationCancellation,
) -> SupportIndex {
    if fixture_enabled() {
        return SupportIndex::default();
    }
    let executor = ProcessFlatpakExecutor::cancellable(cancellation.clone());
    read_support_index(&executor, remotes, &|| cancellation.is_cancelled())
}

pub(crate) fn read_support_index(
    executor: &dyn FlatpakExecutor,
    remotes: &[RemoteInfo],
    is_cancelled: &dyn Fn() -> bool,
) -> SupportIndex {
    let mut index = SupportIndex::default();
    let enabled = remotes.iter().filter(|remote| {
        !remote
            .options
            .split(',')
            .any(|option| option.trim() == "disabled")
            && crate::flatpak_args::validate_remote_name(&remote.name).is_ok()
    });
    for remote in enabled {
        if is_cancelled() {
            break;
        }
        let scope = InstallScope::from_remote_options(&remote.options);
        let flag = match scope {
            InstallScope::User => "--user",
            InstallScope::System => "--system",
            _ => continue,
        };
        let mut args = vec![
            "remote-ls",
            flag,
            "--all",
            "--app",
            COLUMNS,
            "--",
            &remote.name,
        ];
        let raw = run_flatpak(executor, &args).or_else(|error| {
            args.insert(1, "--cached");
            run_flatpak(executor, &args).map_err(|_| error)
        });
        let Ok(raw) = raw else {
            continue;
        };
        if index.default_arch.is_empty()
            && let Ok(arch) = run_flatpak(executor, &["--default-arch"])
        {
            index.default_arch = arch.trim().to_owned();
        }
        let catalog_origin = [FLATHUB_REPOSITORY.origin, ENZIMOS_REPOSITORY.origin]
            .into_iter()
            .find(|origin| matches_catalog_origin(remote, origin));
        index.remotes.push(RemoteSupport {
            scope,
            remote: remote.name.clone(),
            catalog_origin,
            refs: parse_listing(&raw),
        });
    }
    index
}

fn parse_listing(raw: &str) -> HashMap<(String, String, String), RefSupport> {
    parse_columns(raw)
        .into_iter()
        .filter(|cols| cols.len() >= 3)
        .filter(|cols| crate::flatpak_args::validate_app_id(&cols[0]).is_ok())
        .take(MAX_REFS_PER_REMOTE)
        .map(|cols| {
            let support = parse_options(cols.get(3).map_or("", String::as_str));
            ((cols[0].clone(), cols[1].clone(), cols[2].clone()), support)
        })
        .collect()
}

/// Parse a `remote-ls` options cell: `eol=REASON` and `eol-rebase=REF`,
/// comma-separated. The reason is free text and may itself contain commas,
/// so options are located by their `key=` prefix at a field boundary.
fn parse_options(options: &str) -> RefSupport {
    let find = |key: &str| {
        let mut from = 0;
        while let Some(found) = options[from..].find(key) {
            let at = from + found;
            if at == 0 || options[..at].ends_with(',') {
                return Some(at);
            }
            from = at + key.len();
        }
        None
    };
    let eol = find("eol=");
    let rebase = find("eol-rebase=");
    let replacement = rebase.and_then(|at| {
        let value = &options[at + "eol-rebase=".len()..];
        let value = value.split(',').next().unwrap_or_default().trim();
        rebase_app_id(value)
    });
    RefSupport {
        end_of_life: eol.is_some() || rebase.is_some(),
        replacement,
    }
}

/// The app id a rebase ref names: `app/ID/ARCH/BRANCH`, or a bare id.
fn rebase_app_id(value: &str) -> Option<String> {
    let id = match value.strip_prefix("app/") {
        Some(rest) => rest.split('/').next().unwrap_or_default(),
        None if !value.contains('/') => value,
        None => return None,
    };
    crate::flatpak_args::validate_app_id(id)
        .is_ok()
        .then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Listing(Vec<(&'static str, Result<&'static str, &'static str>)>);

    impl FlatpakExecutor for Listing {
        fn execute(&self, args: &[String]) -> Result<String, String> {
            let argv = args.join(" ");
            self.0
                .iter()
                .find(|(expected, _)| *expected == argv)
                .map_or_else(
                    || Err(format!("unexpected: {argv}")),
                    |(_, result)| result.map(str::to_owned).map_err(str::to_owned),
                )
        }
    }

    fn remote(name: &str, url: &str, scope: &str) -> RemoteInfo {
        RemoteInfo {
            name: name.to_owned(),
            title: String::new(),
            url: url.to_owned(),
            options: scope.to_owned(),
        }
    }

    const FLATHUB: &str = "org.example.Current\tx86_64\tstable\t\n\
        org.example.Retired\tx86_64\tstable\teol=No longer maintained, sorry\n\
        org.example.Old\tx86_64\tstable\teol=Renamed,eol-rebase=app/org.example.New/x86_64/stable\n\
        org.example.New\tx86_64\tstable\t\n\
        org.example.Arm\taarch64\tstable\teol=Gone\n\
        org.example.Self\tx86_64\tstable\teol=Moved,eol-rebase=app/org.example.Self/x86_64/stable\n";

    fn index() -> SupportIndex {
        let executor = Listing(vec![
            (
                "remote-ls --user --all --app --columns=application,arch,branch,options -- flathub",
                Ok(FLATHUB),
            ),
            (
                "remote-ls --system --all --app --columns=application,arch,branch,options -- broken",
                Err("network"),
            ),
            (
                "remote-ls --cached --system --all --app --columns=application,arch,branch,options -- broken",
                Err("no cache"),
            ),
            ("--default-arch", Ok("x86_64\n")),
        ]);
        read_support_index(
            &executor,
            &[
                remote("flathub", FLATHUB_REPOSITORY.url, "user"),
                remote("broken", "https://example.invalid/repo", "system"),
                remote("off", "https://example.invalid/off", "user,disabled"),
            ],
            &|| false,
        )
    }

    fn catalogue(id: &str) -> AppEntry {
        AppEntry {
            id: id.to_owned(),
            origin: FLATHUB_REPOSITORY.origin.to_owned(),
            ..Default::default()
        }
    }

    fn installed(id: &str, origin: &str, scope: InstallScope) -> AppEntry {
        AppEntry {
            id: id.to_owned(),
            origin: origin.to_owned(),
            branch: "stable".to_owned(),
            installed: true,
            install_scope: scope,
            ..Default::default()
        }
    }

    #[test]
    fn options_cell_yields_reason_free_end_of_life_and_replacement() {
        assert_eq!(parse_options(""), RefSupport::default());
        assert!(parse_options("eol=a, b, c").end_of_life);
        assert_eq!(
            parse_options("eol=Renamed, see below,eol-rebase=app/org.example.New/x86_64/stable"),
            RefSupport {
                end_of_life: true,
                replacement: Some("org.example.New".to_owned()),
            }
        );
        assert_eq!(
            parse_options("eol-rebase=org.example.New"),
            RefSupport {
                end_of_life: true,
                replacement: Some("org.example.New".to_owned()),
            },
            "a rebase alone still ends the old ref's support"
        );
        assert_eq!(
            parse_options("eol=x,eol-rebase=runtime/org.Bad/x86_64/1").replacement,
            None,
            "only an app ref is offered as a replacement"
        );
        assert!(
            !parse_options("noteol=1").end_of_life,
            "a key is matched only at a field boundary"
        );
    }

    #[test]
    fn catalogue_entries_get_three_distinct_states() {
        let index = index();
        assert_eq!(
            index.state_of(&catalogue("org.example.Current")),
            SupportState::Supported
        );
        assert_eq!(
            index.state_of(&catalogue("org.example.Retired")),
            SupportState::EndOfLife { replacement: None }
        );
        assert_eq!(
            index.state_of(&catalogue("org.example.Old")),
            SupportState::EndOfLife {
                replacement: Some("org.example.New".to_owned())
            }
        );
        assert_eq!(
            index.state_of(&catalogue("org.example.Self")),
            SupportState::EndOfLife { replacement: None },
            "an app is never offered as its own replacement"
        );
        assert_eq!(
            index.state_of(&catalogue("org.example.Missing")),
            SupportState::Unknown,
            "absence from the summary is not support"
        );
        assert_eq!(
            index.state_of(&catalogue("org.example.Arm")),
            SupportState::Unknown,
            "another architecture's marker does not apply"
        );
    }

    #[test]
    fn deployments_are_read_from_their_own_remote_and_scope() {
        let index = index();
        assert_eq!(
            index.state_of(&installed(
                "org.example.Retired",
                "flathub",
                InstallScope::User
            )),
            SupportState::EndOfLife { replacement: None }
        );
        assert_eq!(
            index.state_of(&installed(
                "org.example.Retired",
                "flathub",
                InstallScope::System
            )),
            SupportState::Unknown,
            "the system installation's flathub remote was not listed"
        );
        assert_eq!(
            index.state_of(&installed(
                "org.example.Current",
                "broken",
                InstallScope::System
            )),
            SupportState::Unknown,
            "an unreadable remote leaves its deployments unknown"
        );
    }

    #[test]
    fn an_unreadable_listing_falls_back_to_the_cached_summary() {
        let executor = Listing(vec![
            (
                "remote-ls --user --all --app --columns=application,arch,branch,options -- flathub",
                Err("offline"),
            ),
            (
                "remote-ls --cached --user --all --app --columns=application,arch,branch,options -- flathub",
                Ok("org.example.Retired\tx86_64\tstable\teol=Gone\n"),
            ),
            ("--default-arch", Ok("x86_64")),
        ]);
        let index = read_support_index(
            &executor,
            &[remote("flathub", FLATHUB_REPOSITORY.url, "user")],
            &|| false,
        );
        assert!(
            index
                .state_of(&catalogue("org.example.Retired"))
                .is_end_of_life()
        );
    }

    #[test]
    fn hide_end_of_life_filter_hides_only_confirmed_end_of_life() {
        let index = index();
        let candidates: Vec<AppEntry> = [
            "org.example.Current",
            "org.example.Retired",
            "org.example.Old",
            "org.example.Missing",
        ]
        .into_iter()
        .map(catalogue)
        .collect();
        let filters = crate::model::SearchFilters {
            hide_eol: true,
            ..Default::default()
        };
        let mut shown: Vec<String> =
            crate::model::search_rows_from(candidates.iter(), "example", filters, &index, &[], &[])
                .into_iter()
                .map(|entry| entry.id)
                .collect();
        shown.sort();
        assert_eq!(shown, ["org.example.Current", "org.example.Missing"]);
    }

    #[test]
    fn enzimos_catalogue_entries_use_the_enzimos_remote() {
        let executor = Listing(vec![
            (
                "remote-ls --system --all --app --columns=application,arch,branch,options -- enzimos-apps",
                Ok("dev.enzim.Old\tx86_64\tstable\teol=Gone\n"),
            ),
            ("--default-arch", Ok("x86_64")),
        ]);
        let index = read_support_index(
            &executor,
            &[remote("enzimos-apps", ENZIMOS_REPOSITORY.url, "system")],
            &|| false,
        );
        let entry = AppEntry {
            id: "dev.enzim.Old".to_owned(),
            origin: ENZIMOS_REPOSITORY.origin.to_owned(),
            from_enzimos: true,
            ..Default::default()
        };
        assert!(index.state_of(&entry).is_end_of_life());
    }
}
