// SPDX license classification and pretty-print.

/// Classification of an SPDX license expression.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LicenseKind {
    /// Recognised free / open-source license.
    Foss,
    /// A non-empty string that isn't recognised as FOSS.
    Proprietary,
    /// Empty / missing license.
    #[default]
    Unknown,
}

impl LicenseKind {}

include!("spdx_ids.rs");

// Free per Debian's DFSG but not flagged in the SPDX list; catalogue
// metadata also names the attribution licences without a version.
const FREE_CONTENT_LICENSE_IDS: &[&str] = &["cc-by", "cc-by-3.0", "cc-by-sa", "cc-by-sa-3.0"];

// Catalogue spellings outside the SPDX list, and deprecated SPDX identifiers
// that fold an exception into the name, each with the license it grants.
const LEGACY_LICENSE_ALIASES: &[(&str, &str)] = &[
    ("agpl-3", "agpl-3.0"),
    ("gpl-2", "gpl-2.0"),
    ("gpl-2.0-with-autoconf-exception", "gpl-2.0"),
    ("gpl-2.0-with-bison-exception", "gpl-2.0"),
    ("gpl-2.0-with-classpath-exception", "gpl-2.0"),
    ("gpl-2.0-with-font-exception", "gpl-2.0"),
    ("gpl-2.0-with-gcc-exception", "gpl-2.0"),
    ("gpl-3", "gpl-3.0"),
    ("gpl-3.0-with-autoconf-exception", "gpl-3.0"),
    ("gpl-3.0-with-gcc-exception", "gpl-3.0"),
    ("lgpl-2", "lgpl-2.0"),
    ("lgpl-3", "lgpl-3.0"),
];

// Flathub builds of these apps install proprietary components, the FMOD Ex
// audio library and the game's own media, that neither the declared license
// nor any Flathub metadata marks.
const BUNDLES_PROPRIETARY_COMPONENTS: &[&str] = &[
    "com.qzandronum.Q-Zandronum",
    "org.pjbroad.EternallandsClient",
];

/// Whether an app is open source as Flathub packages it: its declared
/// license is open source, it downloads no extra data at install, and its
/// build bundles no known proprietary component.
pub(crate) fn is_open_source_package(entry: &AppEntry) -> bool {
    classify_license(&entry.license) == LicenseKind::Foss
        && !entry.downloads_extra_data
        && !BUNDLES_PROPRIETARY_COMPONENTS.contains(&entry.id.as_str())
}

/// Classify an SPDX license expression by whether it grants an open-source
/// license: `OR` needs one free alternative, `AND` needs every operand free,
/// and `WITH` follows its base license. Licenses count as free when the SPDX
/// list marks them OSI-approved or FSF-libre.
///
/// Operators are case-insensitive and adjacent licenses without an operator
/// combine as `AND`. Every operand must be a listed license, a well-formed
/// `LicenseRef-` (optionally `=URL`, never free) or a known catalogue alias,
/// and `WITH` takes one listed SPDX exception after a single license. Anything
/// else makes the whole expression not open source, even beside a free
/// alternative. An empty string is `Unknown`.
pub(crate) fn classify_license(spdx: &str) -> LicenseKind {
    if spdx.trim().is_empty() {
        return LicenseKind::Unknown;
    }
    let Some(tokens) = spdx_tokens(spdx) else {
        return LicenseKind::Proprietary;
    };
    let mut parser = SpdxParser {
        tokens: &tokens,
        next: 0,
        depth: 0,
    };
    match parser.or_expression() {
        Some(true) if parser.next == tokens.len() => LicenseKind::Foss,
        _ => LicenseKind::Proprietary,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SpdxToken<'a> {
    Open,
    Close,
    And,
    Or,
    With,
    Id(&'a str),
}

// `None` when the expression holds a character no SPDX token allows.
fn spdx_tokens(expression: &str) -> Option<Vec<SpdxToken<'_>>> {
    let mut tokens = Vec::new();
    let mut rest = expression;
    loop {
        rest = rest.trim_start();
        let Some(first) = rest.chars().next() else {
            return Some(tokens);
        };
        if first == '(' || first == ')' {
            tokens.push(if first == '(' {
                SpdxToken::Open
            } else {
                SpdxToken::Close
            });
            rest = &rest[1..];
            continue;
        }
        let mut word_end = rest
            .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
            .unwrap_or(rest.len());
        let mut closes = 0;
        // `LicenseRef-name=URL` carries a URL that may itself contain parentheses.
        if rest[..word_end].contains('=') {
            word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let word = &rest[..word_end];
            let unbalanced = word
                .matches(')')
                .count()
                .saturating_sub(word.matches('(').count());
            let trailing = word.len() - word.trim_end_matches(')').len();
            closes = unbalanced.min(trailing);
        }
        let word = &rest[..word_end - closes];
        tokens.push(match word.to_ascii_uppercase().as_str() {
            "AND" => SpdxToken::And,
            "OR" => SpdxToken::Or,
            "WITH" => SpdxToken::With,
            _ if is_reference(word) || is_plain_id(word) => SpdxToken::Id(word),
            _ => return None,
        });
        tokens.extend((0..closes).map(|_| SpdxToken::Close));
        rest = &rest[word_end..];
    }
}

fn is_idstring(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn is_plain_id(word: &str) -> bool {
    is_idstring(word.strip_suffix('+').unwrap_or(word))
}

// `LicenseRef-name`, optionally `=URL` as catalogue metadata writes it, or
// `DocumentRef-doc:LicenseRef-name`.
fn is_reference(word: &str) -> bool {
    let (reference, url) = match word.split_once('=') {
        Some((reference, url)) => (reference, Some(url)),
        None => (word, None),
    };
    if url.is_some_and(|url| !is_reference_url(url)) {
        return false;
    }
    let reference = match reference.split_once(':') {
        Some((document, reference)) => {
            let Some(name) = strip_prefix_ignore_case(document, "DocumentRef-") else {
                return false;
            };
            if !is_idstring(name) {
                return false;
            }
            reference
        }
        None => reference,
    };
    strip_prefix_ignore_case(reference, "LicenseRef-").is_some_and(is_idstring)
}

// An absolute `http(s)` URL with a host, as AppStream writes after a
// `LicenseRef-` to link the license text, checked against RFC 3986: valid
// percent-escapes, no user information, and a port no larger than 65535.
fn is_reference_url(url: &str) -> bool {
    let Some(rest) = strip_prefix_ignore_case(url, "https://")
        .or_else(|| strip_prefix_ignore_case(url, "http://"))
    else {
        return false;
    };
    let (rest, fragment) = match rest.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (rest, None),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((rest, query)) => (rest, Some(query)),
        None => (rest, None),
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    is_url_authority(authority)
        && is_url_text(path, b"/")
        && query.is_none_or(|query| is_url_text(query, b"/?"))
        && fragment.is_none_or(|fragment| is_url_text(fragment, b"/?"))
}

// RFC 3986 `pchar`s plus `extra`, with every `%` starting a two-digit escape.
fn is_url_text(text: &str, extra: &[u8]) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            if !bytes
                .get(index + 1..index + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            {
                return false;
            }
            index += 3;
            continue;
        }
        if !(is_url_unreserved_or_sub_delim(byte) || matches!(byte, b':' | b'@') || extra.contains(&byte)) {
            return false;
        }
        index += 1;
    }
    true
}

fn is_url_unreserved_or_sub_delim(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.' | b'_' | b'~' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
        )
}

fn is_url_authority(authority: &str) -> bool {
    let (host, port) = if let Some(literal) = authority.strip_prefix('[') {
        let Some((address, after)) = literal.split_once(']') else {
            return false;
        };
        if address.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match after {
            "" => return true,
            _ => match after.strip_prefix(':') {
                Some(port) => ("", Some(port)),
                None => return false,
            },
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if !authority.starts_with('[')
        && (host.is_empty() || !is_url_text(host, b"") || host.contains([':', '@']))
    {
        return false;
    }
    port.is_none_or(|port| {
        (1..=5).contains(&port.len())
            && port.bytes().all(|byte| byte.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|port| port <= 65_535)
    })
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

// Deeper grouping than catalogue metadata ever needs is refused.
const SPDX_MAX_NESTING: usize = 16;

struct SpdxParser<'t, 'a> {
    tokens: &'t [SpdxToken<'a>],
    next: usize,
    depth: usize,
}

// `None` from a production means the expression is malformed.
impl SpdxParser<'_, '_> {
    fn peek(&self) -> Option<&SpdxToken<'_>> {
        self.tokens.get(self.next)
    }

    fn or_expression(&mut self) -> Option<bool> {
        let mut free = self.and_expression()?;
        while self.peek() == Some(&SpdxToken::Or) {
            self.next += 1;
            free |= self.and_expression()?;
        }
        Some(free)
    }

    fn and_expression(&mut self) -> Option<bool> {
        let mut free = self.with_expression()?;
        loop {
            match self.peek() {
                Some(SpdxToken::And) => self.next += 1,
                Some(SpdxToken::Id(_) | SpdxToken::Open) => {}
                _ => return Some(free),
            }
            free &= self.with_expression()?;
        }
    }

    fn with_expression(&mut self) -> Option<bool> {
        match self.peek()? {
            SpdxToken::Id(id) => {
                let free = license_freedom(id)?;
                self.next += 1;
                if self.peek() != Some(&SpdxToken::With) {
                    return Some(free);
                }
                self.next += 1;
                let Some(SpdxToken::Id(exception)) = self.peek() else {
                    return None;
                };
                let listed = is_listed(SPDX_EXCEPTION_IDS, exception);
                self.next += 1;
                listed.then_some(free)
            }
            SpdxToken::Open => {
                if self.depth == SPDX_MAX_NESTING {
                    return None;
                }
                self.next += 1;
                self.depth += 1;
                let free = self.or_expression()?;
                self.depth -= 1;
                if self.peek() != Some(&SpdxToken::Close) {
                    return None;
                }
                self.next += 1;
                // SPDX allows `WITH` only after a single license.
                (self.peek() != Some(&SpdxToken::With)).then_some(free)
            }
            _ => None,
        }
    }
}

fn is_listed(ids: &[&str], id: &str) -> bool {
    ids.binary_search_by(|listed| {
        listed
            .bytes()
            .cmp(id.bytes().map(|b| b.to_ascii_lowercase()))
    })
    .is_ok()
}

// Whether a license operand is free, or `None` when it names no license.
fn license_freedom(id: &str) -> Option<bool> {
    if is_reference(id) {
        return Some(false);
    }
    let id = id.to_ascii_lowercase();
    listed_freedom(&id).or_else(|| {
        let base = id.strip_suffix('+')?;
        if base.ends_with('+') {
            return None;
        }
        listed_freedom(base)
    })
}

fn listed_freedom(id: &str) -> Option<bool> {
    if FREE_CONTENT_LICENSE_IDS.contains(&id) {
        return Some(true);
    }
    if let Some((_, base)) = LEGACY_LICENSE_ALIASES.iter().find(|(alias, _)| *alias == id) {
        return Some(is_listed(OSI_OR_FSF_LICENSE_IDS, base));
    }
    is_listed(SPDX_LICENSE_IDS, id).then(|| is_listed(OSI_OR_FSF_LICENSE_IDS, id))
}

/// Map a raw SPDX expression to a compact human-readable label, mirroring
/// what a person would call the license verbally. Trims common `-only` /
/// `-or-later` suffixes into `+` shorthand, strips the version scaffolding
/// from `GPL-3.0` → `GPL 3.0`, and collapses `LicenseRef-proprietary=...`
/// URL forms to a plain `Proprietary`. Falls back to the input trimmed +
/// whitespace-normalised so an unknown-but-legible SPDX string still reads
/// cleanly in the tile.
pub(crate) fn pretty_license(spdx: &str) -> String {
    let trimmed = spdx.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // `LicenseRef-proprietary`, `LicenseRef-proprietary=https://...` — both
    // collapse to "Proprietary". Flathub uses these for closed-source apps
    // with a link to the vendor's EULA.
    let upper = trimmed.to_ascii_uppercase();
    if upper.starts_with("LICENSEREF-PROPRIETARY") || upper == "PROPRIETARY" {
        return "Proprietary".to_owned();
    }
    // Compound expressions: prettify each atom in place, preserve joiners.
    // Simple tokeniser preserves whitespace between atoms via `split_whitespace`.
    if upper.contains(" AND ") || upper.contains(" OR ") || upper.contains(" WITH ") {
        let out: Vec<String> = trimmed
            .split_whitespace()
            .map(|tok| {
                let up = tok.to_ascii_uppercase();
                if up == "AND" || up == "OR" || up == "WITH" {
                    up.to_ascii_lowercase()
                } else {
                    pretty_single_license(tok)
                }
            })
            .collect();
        return out.join(" ");
    }
    pretty_single_license(trimmed)
}

// Prettify a single (non-compound) SPDX atom. Split out so the compound
// branch above can reuse it per-token.
fn pretty_single_license(atom: &str) -> String {
    // Strip surrounding parens (SPDX allows `(MIT)` etc.).
    let atom = atom.trim_matches(|c: char| c == '(' || c == ')');
    let upper = atom.to_ascii_uppercase();
    // Extract `-or-later` / `-only` suffixes to render as `+` / no marker.
    let (base, marker) = if let Some(stripped) = upper.strip_suffix("-OR-LATER") {
        (stripped, "+")
    } else if let Some(stripped) = upper.strip_suffix("-ONLY") {
        (stripped, "")
    } else {
        (upper.as_str(), "")
    };

    // Well-known families: turn `GPL-3.0` → `GPL 3.0`, `MIT` → `MIT`,
    // `APACHE-2.0` → `Apache 2.0`, `BSD-3-CLAUSE` → `BSD 3-Clause`, etc.
    // Table of (upper-prefix, display-prefix). Keep the longer prefix first
    // so `LGPL-` beats `GPL-`.
    const FAMILIES: &[(&str, &str)] = &[
        ("AGPL-", "AGPL "),
        ("LGPL-", "LGPL "),
        ("GPL-", "GPL "),
        ("APACHE-", "Apache "),
        ("MPL-", "MPL "),
        ("EPL-", "EPL "),
        ("BSL-", "BSL "),
        ("CDDL-", "CDDL "),
        ("EUPL-", "EUPL "),
        ("CC-BY-SA-", "CC BY-SA "),
        ("CC-BY-", "CC BY "),
        ("CC0-", "CC0 "),
        ("OFL-", "OFL "),
        ("ZPL-", "ZPL "),
    ];
    for (family, display) in FAMILIES {
        if let Some(rest) = base.strip_prefix(family) {
            // `rest` is the version part (e.g. `3.0`, `3-CLAUSE`). Lowercase
            // the suffix so `BSD-3-CLAUSE` → `BSD 3-Clause`, preserving
            // hyphens in multi-part suffixes.
            let suffix = format_license_suffix(rest);
            return format!("{display}{suffix}{marker}");
        }
    }
    // BSD family: `BSD-3-CLAUSE` → `BSD 3-Clause`; `BSD-2-CLAUSE` → `BSD 2-Clause`.
    if let Some(rest) = base.strip_prefix("BSD-") {
        return format!("BSD {}{}", format_license_suffix(rest), marker);
    }
    // Short single-word licenses we spell as-is (canonical casing).
    const EXACT: &[(&str, &str)] = &[
        ("MIT", "MIT"),
        ("ISC", "ISC"),
        ("UNLICENSE", "Unlicense"),
        ("0BSD", "0BSD"),
        ("WTFPL", "WTFPL"),
        ("ZLIB", "zlib"),
        ("NCSA", "NCSA"),
        ("CC0", "CC0"),
        ("X11", "X11"),
    ];
    for (up, display) in EXACT {
        if base == *up {
            return format!("{display}{marker}");
        }
    }
    // `LicenseRef-<name>`: strip the prefix and title-case what remains.
    if let Some(rest) = base.strip_prefix("LICENSEREF-") {
        return title_case_word(rest);
    }
    // Fallback: normalise casing on the input but leave content intact.
    // Uppercase the first letter of each hyphen-separated part.
    title_case_word(base)
}

// Lowercase a `-`-suffixed license version fragment so `3-CLAUSE` →
// `3-Clause`, `2.0` → `2.0`, `1.1` → `1.1`. Keeps hyphens intact.
fn format_license_suffix(s: &str) -> String {
    s.split('-')
        .map(title_case_word)
        .collect::<Vec<_>>()
        .join("-")
}

fn title_case_word(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => {
            let head: String = c.to_uppercase().collect();
            let tail: String = chars.as_str().to_ascii_lowercase();
            head + &tail
        }
        None => String::new(),
    }
}

/// Extract a human-readable age rating from an OARS content-rating map.
/// The map values are severity levels (`none`/`mild`/`moderate`/`intense`);
/// we take the highest and map to a familiar "12+" / "17+" style label so a
/// non-specialist reader gets an at-a-glance signal.
pub(crate) fn format_age_rating(rating: &std::collections::HashMap<String, String>) -> String {
    // Ignore the meta "oars-1.0"/"oars-1.1" version key when looking at levels.
    let severity_order = ["intense", "moderate", "mild", "none"];
    let mut max_idx = severity_order.len(); // = "unset"
    for (key, value) in rating {
        if key.starts_with("oars-") {
            continue;
        }
        let v = value.trim().to_ascii_lowercase();
        if let Some(idx) = severity_order.iter().position(|s| *s == v)
            && idx < max_idx
        {
            max_idx = idx;
        }
    }
    match max_idx {
        0 => "17+".to_owned(), // intense
        1 => "12+".to_owned(), // moderate
        2 => "7+".to_owned(),  // mild
        3 => "3+".to_owned(),  // none
        _ => String::new(),    // no keys with recognised severities
    }
}

#[cfg(test)]
mod license_tests {
    use super::{LicenseKind, classify_license};

    #[track_caller]
    fn assert_kind(kind: LicenseKind, expressions: &[&str]) {
        for expression in expressions {
            assert_eq!(classify_license(expression), kind, "{expression}");
        }
    }

    // An independent set of valid, quirky and malformed expressions. A
    // malformed operand beside a free `OR` alternative must not pass.
    const INDEPENDENT_CASES: &[(LicenseKind, &str)] = &[
        (LicenseKind::Unknown, ""),
        (LicenseKind::Unknown, "   "),
        (LicenseKind::Foss, "MIT OR LicenseRef-proprietary=https://example.com/eula_(v3)"),
        (LicenseKind::Foss, "( LicenseRef-proprietary=https://example.com/eula_(v3) OR GPL-3 )"),
        (LicenseKind::Proprietary, "(MIT OR GPL-3) LicenseRef-proprietary=https://example.com/license"),
        (LicenseKind::Foss, "MIT OR (GPL-3 and LicenseRef-proprietary)"),
        (LicenseKind::Proprietary, "(MIT OR GPL-3) and LicenseRef-proprietary"),
        (LicenseKind::Foss, "GPL-2.0-only with Classpath-exception-2.0"),
        (LicenseKind::Foss, "GPL-2.0-with-GCC-exception"),
        (LicenseKind::Foss, "GPL-3+"),
        (LicenseKind::Foss, "Apache-2.0 MIT"),
        (LicenseKind::Foss, "MIT AND CC-BY-3.0"),
        (LicenseKind::Foss, "MIT AND CC-BY-SA-3.0"),
        (LicenseKind::Foss, "MIT AND CC-BY"),
        (LicenseKind::Foss, "MIT AND CC-BY-SA"),
        (LicenseKind::Proprietary, "MIT AND CC-BY-NC-3.0"),
        (LicenseKind::Proprietary, "MIT AND CC-BY-ND-3.0"),
        (LicenseKind::Proprietary, "LicenseRef-x OR DocumentRef-y:LicenseRef-z"),
        (LicenseKind::Proprietary, "MIT OR"),
        (LicenseKind::Proprietary, "MIT OR ()"),
        (LicenseKind::Proprietary, "MIT OR (Apache-2.0 AND)"),
        (LicenseKind::Proprietary, "MIT AND OR Apache-2.0"),
        (LicenseKind::Proprietary, "MIT OR Apache-2.0)"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-"),
        (LicenseKind::Proprietary, "MIT OR GPL-3.0++"),
        (LicenseKind::Proprietary, "MIT OR ???"),
        (LicenseKind::Proprietary, "MIT OR InventedId-1.0"),
        (LicenseKind::Proprietary, "MIT OR GPL-2.0-only WITH Unknown-exception"),
        (LicenseKind::Proprietary, "(MIT OR Apache-2.0) WITH Classpath-exception-2.0"),
        (LicenseKind::Proprietary, "GPL-2.0-with-invented-exception"),
        (LicenseKind::Proprietary, "MIT OR Apache-2.0, BSD-3-Clause"),
        (LicenseKind::Proprietary, "MIT OR Classpath-exception-2.0"),
        (LicenseKind::Proprietary, "(MIT OR LicenseRef-proprietary=) "),
        (LicenseKind::Foss, "MIT OR CC-BY-NC-4.0"),
        (LicenseKind::Foss, "MIT OR DocumentRef-vendor:LicenseRef-local"),
        (LicenseKind::Proprietary, "MIT OR DocumentRef-:LicenseRef-local"),
        (LicenseKind::Proprietary, "MIT OR DocumentRef-vendor:LicenseRef-"),
        (LicenseKind::Proprietary, "MIT OR DocumentRef-vendor:DocumentRef-other:LicenseRef-local"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-proprietary+"),
        (LicenseKind::Proprietary, "MIT OR GPL-2.0-only WITH Classpath-exception-2.0+"),
        (LicenseKind::Proprietary, "MIT OR (GPL-2.0-only) WITH Classpath-exception-2.0"),
        (LicenseKind::Proprietary, "MIT OR GPL-2.0-only WITH Classpath-exception-2.0 WITH LLVM-exception"),
        (LicenseKind::Proprietary, "MIT OR AdditionRef-example"),
        (LicenseKind::Proprietary, "MIT OR GPL-2.0-only WITH AdditionRef-local"),
        (LicenseKind::Proprietary, "Apache-2.0 WITH AdditionRef-local"),
        (LicenseKind::Foss, "Apache-2.0 WITH LLVM-exception"),
        (LicenseKind::Foss, "(MIT OR LicenseRef-proprietary=https://example.com/eula_(v3))"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-proprietary=???"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-proprietary=https://"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-proprietary=https://example.com/\u{1f642}"),
        (LicenseKind::Proprietary, "MIT OR proprietary"),
        (LicenseKind::Proprietary, "MIT OR GPL-2.0-only+++"),
        (LicenseKind::Proprietary, "MIT OR CECILL-2.1 / BSD-2-Clause"),
        (LicenseKind::Foss, "MIT AND (GPL-2.0-only WITH Classpath-exception-2.0)"),
        (LicenseKind::Proprietary, "MIT OR GPL\u{2011}2.0-only"),
        (LicenseKind::Foss, "MIT OR LicenseRef-Public-Domain"),
        (LicenseKind::Proprietary, "(MIT OR BSD-3-Clause"),
        (LicenseKind::Foss, "(MIT)(Apache-2.0)"),
        (LicenseKind::Foss, "MIT OR GPL-2.0-only WITH classpath-exception-2.0"),
        (LicenseKind::Proprietary, "MIT OR GPL-2.0-only WITH AdditionRef-custom"),
        (LicenseKind::Foss, "MIT OR LicenseRef-local=HtTpS://example.org:443/a%20b?q=a%3Fb#c"),
        (LicenseKind::Foss, "MIT OR DocumentRef-vendor:LicenseRef-local=http://localhost/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https:///license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://example.org:port/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://example.org/eula%ZZ"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://example.org/eula<bad>"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://example.org/eula%2"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://example.org/#foo#bar"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://example.org:65536/eula"),
        (LicenseKind::Foss, "MIT OR LicenseRef-local=https://[2001:db8::1]/license"),
        (LicenseKind::Foss, "MIT OR LicenseRef-local=https://[::1]:8443/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://[:::::]/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://[1.2.3.4:]/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://[::1]x/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://[::1]example.org/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=https://[::1]:/license"),
        (LicenseKind::Foss, "MIT OR LicenseRef-local=http://127.0.0.1/license"),
        (LicenseKind::Proprietary, "MIT OR LicenseRef-local=ftp://example.org/license"),
        (LicenseKind::Foss, "MIT OR ((((((((((((((((Apache-2.0))))))))))))))))"),
        (LicenseKind::Proprietary, "MIT OR (((((((((((((((((Apache-2.0)))))))))))))))))"),
    ];

    #[test]
    fn independent_expressions_classify_as_expected() {
        for (kind, expression) in INDEPENDENT_CASES {
            assert_eq!(classify_license(expression), *kind, "{expression:?}");
        }
    }

    #[test]
    fn grouping_deeper_than_the_nesting_limit_is_refused() {
        let nested = |depth: usize| format!("{}MIT{}", "(".repeat(depth), ")".repeat(depth));
        assert_eq!(classify_license(&nested(16)), LicenseKind::Foss);
        assert_eq!(classify_license(&nested(17)), LicenseKind::Proprietary);
        assert_eq!(classify_license(&nested(100_000)), LicenseKind::Proprietary);
    }

    #[test]
    fn exceptions_follow_their_base_license() {
        assert_kind(
            LicenseKind::Foss,
            &[
                "GPL-2.0-only WITH Classpath-exception-2.0",
                "GPL-2.0-or-later WITH Classpath-exception-2.0",
                "AGPL-3.0-only WITH GPL-3.0-linking-exception",
                "gpl-2.0-only with classpath-exception-2.0",
                "GPL-2.0-with-classpath-exception",
            ],
        );
        assert_kind(
            LicenseKind::Proprietary,
            &[
                "LicenseRef-proprietary WITH Classpath-exception-2.0",
                "MIT WITH AdditionRef-Commons-Clause",
                "GPL-2.0-only WITH",
            ],
        );
    }

    #[test]
    fn catalogue_expressions_classify_by_their_operators() {
        assert_kind(
            LicenseKind::Foss,
            &[
                "GPL-3.0-or-later",
                "GPL-3.0+",
                "GPL-3",
                "LGPL-2.1+",
                "MIT OR Apache-2.0",
                "GPL-2.0 or GPL-3.0",
                "GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL",
                "BSD-3-Clause and LGPL-2.1+ and Apache-2.0 and IJG and MIT and GPL-2.0+ and ISC and OpenSSL and (MPL-1.1 or GPL-2.0 or LGPL-2.0)",
                "GPL-2.0-only GPL-2.0-or-later LGPL-2.1-or-later MIT BSD-3-Clause BSD-4-Clause",
                "GPL-3.0+ and CC-BY and OFL-1.1",
                "Zlib and CC-BY-SA-3.0+",
                "GPL-2.0+ and GFDL-1.3",
                "CECILL-2.1 or GPL-2.0+",
                "MIT-0 OR CC0-1.0",
                "BlueOak-1.0.0",
                "Vim",
                "BSD-2-Clause-FreeBSD",
            ],
        );
        assert_kind(
            LicenseKind::Proprietary,
            &[
                "LicenseRef-proprietary",
                "LicenseRef-proprietary=https://www.jetbrains.com/legal/docs/toolbox/user/",
                "LicenseRef-proprietary AND GPL-2.0 AND LGPL-2.1-only",
                "GPL-3.0-or-later AND LicenseRef-proprietary=https://github.com/keshavbhatt/glate-ng/blob/main/LICENSES/LicenseRef-Ktechpit-Licensing-Module.txt",
                "LicenseRef-NON-AI MPL-2.0",
                "LicenseRef-Source-First-1.1=https://github.com/futo-org/Grayjay.Desktop/blob/master/LICENSE.md",
                "CC-BY-NC-SA-4.0",
                "Zlib AND CC-BY-3.0 AND CC-BY-NC-SA-4.0",
                "GPL-2.0+ AND CC-BY-SA-4.0 AND CC-BY-ND-4.0",
                "SSPL-1.0",
                "SUL-1.0",
                "GPL-3.0 AND (MIT",
                "MIT)",
                "AND MIT",
            ],
        );
        assert_kind(LicenseKind::Unknown, &["", "  "]);
    }

    #[test]
    fn a_free_alternative_licenses_the_whole_expression() {
        assert_kind(
            LicenseKind::Foss,
            &[
                "MIT OR LicenseRef-proprietary",
                "(LicenseRef-proprietary=https://example.com/eula_(v2) OR MIT)",
                "(LicenseRef-proprietary AND GPL-3.0-only) OR (Apache-2.0)",
            ],
        );
        assert_kind(
            LicenseKind::Proprietary,
            &["(MIT OR LicenseRef-proprietary) AND LicenseRef-proprietary=https://example.com/(eula)"],
        );
    }
}
