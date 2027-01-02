//! Match the file types declared in Flatpak's local AppStream catalogue.
use super::{KNOWN_CATALOG_REPOSITORIES, local_icons::LocalIcons, matches_catalog_origin};
use quick_xml::{Reader, events::Event};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read};

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Matches {
    pub extension: String,
    pub apps: BTreeSet<(String, String)>,
    pub available: bool,
}

pub(crate) fn media_type(uri: &str) -> Option<&str> {
    let mime = uri.strip_prefix("enzim-store:open/")?;
    let (kind, subtype) = mime.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part.len() <= 127
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    (valid(kind) && valid(subtype)).then_some(mime)
}

pub(crate) fn lookup(mime: &str) -> Matches {
    let mut result = Matches::default();
    let Ok(remotes) = super::list_remotes_with_fixture(false) else {
        return result;
    };
    let cache = LocalIcons::from_env();
    let aliases = std::fs::read_to_string("/usr/share/mime/aliases").unwrap_or_default();
    let canonical = |name: &str| {
        aliases.lines().find_map(|line| {
            let (alias, target) = line.split_once(' ')?;
            (alias == name).then_some(target)
        })
    };
    let mime = canonical(mime).unwrap_or(mime);
    let mut types = vec![mime];
    types.extend(aliases.lines().filter_map(|line| {
        let (alias, target) = line.split_once(' ')?;
        (target == mime).then_some(alias)
    }));
    if let Ok(globs) = std::fs::read_to_string("/usr/share/mime/globs2")
        && let Some(ext) = globs.lines().find_map(|line| {
            let mut fields = line.split(':');
            fields.next()?;
            if !types.contains(&fields.next()?) {
                return None;
            }
            let ext = fields.next()?.strip_prefix("*.")?;
            (ext.len() <= 12 && ext.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(ext)
        })
    {
        result.extension = ext.to_owned();
    }
    for remote in remotes {
        let Some(repo) = KNOWN_CATALOG_REPOSITORIES
            .iter()
            .find(|r| matches_catalog_origin(&remote, r.origin))
        else {
            continue;
        };
        let Some(file) = cache.appstream_xml(&remote) else {
            continue;
        };
        let input = flate2::read::GzDecoder::new(file.take(32 << 20));
        if let Some(ids) = declarations(BufReader::new(input.take(128 << 20)), &types) {
            result.available = true;
            result
                .apps
                .extend(ids.into_iter().map(|id| (repo.origin.to_owned(), id)));
        }
    }
    result
}

fn declarations(input: impl BufRead, types: &[&str]) -> Option<Vec<String>> {
    let mut reader = Reader::from_reader(input);
    let mut buf = Vec::new();
    let mut path = Vec::new();
    let mut id = None;
    let mut bundle = None;
    let mut matches = false;
    let mut apps = Vec::new();
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(tag) => {
                if path.len() >= 64 {
                    return None;
                }
                path.push(tag.name().as_ref().to_vec());
            }
            Event::Text(text) if path.len() >= 3 && path[1] == b"component" => {
                match (path.len(), path[2].as_slice()) {
                    (3, b"id") => id = Some(text.decode().ok()?.trim().to_owned()),
                    (3, b"bundle") => {
                        let value = text.decode().ok()?;
                        if let Some(app) = value.trim().strip_prefix("app/") {
                            bundle = app.split('/').next().map(str::to_owned);
                        }
                    }
                    (4, b"provides") if path[3] == b"mediatype" => {
                        matches |= types.contains(&text.decode().ok()?.trim())
                    }
                    (4, b"mimetypes") if path[3] == b"mimetype" => {
                        matches |= types.contains(&text.decode().ok()?.trim())
                    }
                    _ => {}
                }
            }
            Event::End(_) => {
                if path.len() == 2 {
                    // Older AppStream IDs end in .desktop. Prefer the actual Flatpak ref.
                    let app = bundle.take().or_else(|| {
                        id.as_deref()
                            .map(|name| name.trim_end_matches(".desktop").to_owned())
                    });
                    id = None;
                    if let Some(app) = app
                        && matches
                    {
                        apps.push(app);
                    }
                    matches = false;
                }
                path.pop()?;
            }
            Event::Eof => return path.is_empty().then_some(apps),
            _ => {}
        }
        buf.clear();
    }
}

#[cfg(test)]
#[test]
fn matches_only_declared_file_types() {
    let xml = b"<components><component><id>a.b.C</id><summary>image/png</summary></component><component><id>d.e.F.desktop</id><provides><mediatype>image/png</mediatype></provides></component></components>";
    assert_eq!(declarations(&xml[..], &["image/png"]).unwrap(), ["d.e.F"]);
}
