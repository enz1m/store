// Flatpak repository summaries: which apps download extra data at install.
//
// Flatpak publishes an index (`summary.idx`, GVariant `(a{s(ayaaya{sv})}a{sv})`)
// naming one sub-summary per architecture subset, and each sub-summary
// (`(a(s(taya{sv}))a{sv})`) carries every ref's metadata keyfile in its
// `xa.data` entry `(tts)`. An app whose metadata has an `[Extra Data]` group
// downloads files at install time that the repository does not build or
// host, as proprietary apps do.

/// Upper bound on a decompressed sub-summary.
const REPO_SUMMARY_MAX_BYTES: u64 = 96 * 1024 * 1024;

/// The sub-summary subset for this machine's architecture.
pub(crate) fn repo_summary_subset() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("x86_64"),
        "aarch64" => Some("aarch64"),
        _ => None,
    }
}

/// The hex checksum the index names for `subset`'s sub-summary.
pub(crate) fn summary_subset_checksum(index: &[u8], subset: &str) -> Option<String> {
    let [subsets, _] = gvariant_struct(index, [Member::Variable(8), Member::Variable(8)])?;
    for entry in gvariant_array(subsets, 8)? {
        let [name, value] = gvariant_struct(entry, [Member::Variable(1), Member::Variable(8)])?;
        if gvariant_str(name)? != subset {
            continue;
        }
        let [checksum, _, _] = gvariant_struct(
            value,
            [Member::Variable(1), Member::Variable(1), Member::Variable(8)],
        )?;
        if checksum.len() != 32 {
            return None;
        }
        return Some(checksum.iter().map(|byte| format!("{byte:02x}")).collect());
    }
    None
}

/// Lowercase hex SHA-256 of `data`, as the index names a sub-summary.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Decompresses a gzip sub-summary, bounded by [`REPO_SUMMARY_MAX_BYTES`].
pub(crate) fn gunzip_repo_summary(compressed: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut summary = Vec::new();
    flate2::read::GzDecoder::new(compressed)
        .take(REPO_SUMMARY_MAX_BYTES + 1)
        .read_to_end(&mut summary)
        .ok()?;
    (summary.len() as u64 <= REPO_SUMMARY_MAX_BYTES).then_some(summary)
}

/// The apps a sub-summary lists, and those whose metadata declares extra data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RepoSummaryApps {
    pub listed: std::collections::BTreeSet<String>,
    pub extra_data: std::collections::BTreeSet<String>,
}

/// The apps a sub-summary lists, or `None` when it is malformed or lists no
/// app.
pub(crate) fn summary_apps(summary: &[u8]) -> Option<RepoSummaryApps> {
    let [refs, _] = gvariant_struct(summary, [Member::Variable(8), Member::Variable(8)])?;
    let mut listed = std::collections::BTreeSet::new();
    let mut apps = std::collections::BTreeSet::new();
    for entry in gvariant_array(refs, 8)? {
        let [name, data] = gvariant_struct(entry, [Member::Variable(1), Member::Variable(8)])?;
        let Some(app) = gvariant_str(name)?
            .strip_prefix("app/")
            .and_then(|rest| rest.split('/').next())
        else {
            continue;
        };
        listed.insert(app.to_owned());
        let [_, _, extensions] = gvariant_struct(
            data,
            [Member::Fixed(8, 8), Member::Variable(1), Member::Variable(8)],
        )?;
        for extension in gvariant_array(extensions, 8)? {
            let [key, value] = gvariant_struct(extension, [Member::Variable(1), Member::Variable(8)])?;
            if gvariant_str(key)? != "xa.data" {
                continue;
            }
            let (value, signature) = gvariant_variant(value)?;
            if signature != b"(tts)" || value.len() < 16 {
                return None;
            }
            let metadata = gvariant_str(&value[16..])?;
            if metadata.lines().any(|line| line.trim() == "[Extra Data]") {
                apps.insert(app.to_owned());
            }
        }
    }
    (!listed.is_empty()).then_some(RepoSummaryApps {
        listed,
        extra_data: apps,
    })
}

// Width of the framing offsets in a serialized container of `len` bytes.
fn gvariant_offset_size(len: usize) -> usize {
    match len {
        0..=0xff => 1,
        0x100..=0xffff => 2,
        0x1_0000..=0xffff_ffff => 4,
        _ => 8,
    }
}

fn gvariant_offset(data: &[u8], at: usize, size: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(size)?)?;
    let mut value = 0u64;
    for (shift, byte) in bytes.iter().enumerate() {
        value |= u64::from(*byte) << (8 * shift);
    }
    usize::try_from(value).ok()
}

fn gvariant_align(offset: usize, alignment: usize) -> usize {
    offset.next_multiple_of(alignment)
}

#[derive(Clone, Copy)]
enum Member {
    // A fixed-size member: its size and alignment.
    Fixed(usize, usize),
    // A variable-size member and its alignment.
    Variable(usize),
}

// Splits a serialized struct. Every variable member but the last stores its
// end in the framing offsets at the struct's end, in reverse order.
fn gvariant_struct<const N: usize>(data: &[u8], members: [Member; N]) -> Option<[&[u8]; N]> {
    let size = gvariant_offset_size(data.len());
    let mut parts = [&data[..0]; N];
    let mut start = 0;
    let mut framing = data.len();
    for (index, member) in members.into_iter().enumerate() {
        let last = index + 1 == N;
        let (alignment, end) = match member {
            Member::Fixed(length, alignment) => {
                (alignment, gvariant_align(start, alignment).checked_add(length)?)
            }
            Member::Variable(alignment) if last => (alignment, framing),
            Member::Variable(alignment) => {
                framing = framing.checked_sub(size)?;
                (alignment, gvariant_offset(data, framing, size)?)
            }
        };
        start = gvariant_align(start, alignment);
        if start > end || end > framing {
            return None;
        }
        parts[index] = &data[start..end];
        start = end;
    }
    Some(parts)
}

// Elements of an array of variable-sized values aligned to `alignment`.
fn gvariant_array(data: &[u8], alignment: usize) -> Option<Vec<&[u8]>> {
    if data.is_empty() {
        return Some(Vec::new());
    }
    let size = gvariant_offset_size(data.len());
    let table = gvariant_offset(data, data.len().checked_sub(size)?, size)?;
    let span = data.len().checked_sub(table)?;
    if table > data.len() || span == 0 || span % size != 0 {
        return None;
    }
    let mut elements = Vec::with_capacity(span / size);
    let mut start = 0;
    for index in 0..span / size {
        let end = gvariant_offset(data, table + index * size, size)?;
        start = gvariant_align(start, alignment);
        if start > end || end > table {
            return None;
        }
        elements.push(&data[start..end]);
        start = end;
    }
    // Canonical framing leaves no bytes between the last element and the table.
    (start == table).then_some(elements)
}

fn gvariant_str(data: &[u8]) -> Option<&str> {
    std::str::from_utf8(data.strip_suffix(&[0])?).ok()
}

// A variant's value and type signature.
fn gvariant_variant(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let separator = data.iter().rposition(|byte| *byte == 0)?;
    Some((&data[..separator], &data[separator + 1..]))
}

#[cfg(test)]
mod repo_summary_tests {
    use super::{gunzip_repo_summary, sha256_hex, summary_apps, summary_subset_checksum};

    // Serialized with GLib: five app refs and a runtime, of which one app
    // (on two branches) and the runtime declare extra data.
    const INDEX: &[u8] = include_bytes!("../../../tests/fixtures/repo-summary/summary.idx");
    const SUB_SUMMARY: &[u8] = include_bytes!("../../../tests/fixtures/repo-summary/sub-summary.gz");
    const SUB_SUMMARY_CHECKSUM: &str =
        "637b193e7c2e2aac5046d148697d3b69bad888de01b0151f9db8c74698ca2e56";
    // The same summary without its last seven bytes, indexed by its own digest.
    const TRUNCATED: &[u8] =
        include_bytes!("../../../tests/fixtures/repo-summary/truncated-sub-summary.gz");

    #[test]
    fn the_index_names_each_subset_by_checksum() {
        assert_eq!(
            summary_subset_checksum(INDEX, "x86_64").as_deref(),
            Some(SUB_SUMMARY_CHECKSUM)
        );
        assert_eq!(
            summary_subset_checksum(INDEX, "aarch64").as_deref(),
            Some(SUB_SUMMARY_CHECKSUM)
        );
        assert_eq!(
            summary_subset_checksum(INDEX, "floss-x86_64").as_deref(),
            Some("0".repeat(64).as_str())
        );
        assert_eq!(summary_subset_checksum(INDEX, "riscv64"), None);
    }

    #[test]
    fn listed_apps_and_those_that_declare_extra_data_are_read() {
        let summary = gunzip_repo_summary(SUB_SUMMARY).expect("gzip");
        assert_eq!(sha256_hex(&summary), SUB_SUMMARY_CHECKSUM);
        let apps = summary_apps(&summary).expect("a well-formed sub-summary");
        assert_eq!(
            apps.listed.into_iter().collect::<Vec<_>>(),
            [
                "org.bluej.BlueJ",
                "org.example.Downloads",
                "org.example.Open",
                "org.pjbroad.EternallandsClient"
            ]
        );
        assert_eq!(
            apps.extra_data.into_iter().collect::<Vec<_>>(),
            ["org.example.Downloads"]
        );
    }

    #[test]
    fn truncated_or_corrupted_summaries_are_refused_without_panicking() {
        let summary = gunzip_repo_summary(SUB_SUMMARY).expect("gzip");
        for length in 0..summary.len() {
            assert_eq!(summary_apps(&summary[..length]), None, "{length} bytes");
        }
        for length in 0..INDEX.len() {
            let _ = summary_subset_checksum(&INDEX[..length], "x86_64");
        }
        let truncated = gunzip_repo_summary(TRUNCATED).expect("gzip");
        assert_eq!(summary_apps(&truncated), None);
        let mut corrupted = summary.clone();
        let last = corrupted.len() - 1;
        corrupted[last] = 0xff;
        assert_eq!(summary_apps(&corrupted), None);
        assert_eq!(gunzip_repo_summary(&SUB_SUMMARY[..SUB_SUMMARY.len() / 2]), None);
    }
}
