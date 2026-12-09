//! Validation and argument construction for values passed to Flatpak.
//!
//! Catalogue, cache, and CLI output are all external input.  Every Flatpak
//! effect validates those values again, then places a single `--` before the
//! first operand so an operand can never be reinterpreted as an option.

/// Flatpak's application-ID grammar, as enforced by `flatpak_is_valid_name`.
///
/// An ID is at most 255 bytes and has at least three non-empty, dot-separated
/// components. Each component starts with an ASCII letter or underscore and
/// continues with ASCII letters, digits or underscores; the last component may
/// also contain `-`, including as its first character. The first component can
/// never be the last, so an accepted ID never begins with `-` or `.`.
pub(crate) fn validate_app_id(app_id: &str) -> Result<(), String> {
    fn component_is_valid(component: &str, last: bool) -> bool {
        let allowed =
            |byte: u8| byte.is_ascii_alphabetic() || byte == b'_' || (last && byte == b'-');
        let mut bytes = component.bytes();
        bytes.next().is_some_and(allowed)
            && bytes.all(|byte| allowed(byte) || byte.is_ascii_digit())
    }
    let invalid = || Err("invalid Flatpak application ID".into());
    if app_id.len() > 255 {
        return invalid();
    }
    let components = app_id.split('.').collect::<Vec<_>>();
    let Some((last, leading)) = components.split_last() else {
        return invalid();
    };
    if leading.len() < 2
        || !leading
            .iter()
            .all(|component| component_is_valid(component, false))
        || !component_is_valid(last, true)
    {
        return invalid();
    }
    Ok(())
}

/// Validate a Flatpak remote name before it becomes an operand.
pub(crate) fn validate_remote_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 255
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err("invalid Flatpak remote name".into());
    }
    Ok(())
}

/// An argument vector whose operands are protected from option parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlatpakArgs {
    args: Vec<String>,
    operands_started: bool,
}

impl FlatpakArgs {
    pub(crate) fn new(subcommand: &str) -> Self {
        Self {
            args: vec![subcommand.to_owned()],
            operands_started: false,
        }
    }

    pub(crate) fn options<'a>(&mut self, options: impl IntoIterator<Item = &'a str>) {
        debug_assert!(!self.operands_started, "options must precede operands");
        self.args.extend(options.into_iter().map(str::to_owned));
    }

    /// Append caller data as one name=value option, refusing NUL and ASCII control characters.
    ///
    /// Semantic validation of the value remains the caller's responsibility.
    pub(crate) fn option_with_value(&mut self, name: &str, value: &str) {
        debug_assert!(!self.operands_started, "options must precede operands");
        debug_assert!(
            name.starts_with("--"),
            "an option carries its own leading dashes"
        );
        debug_assert!(
            !value.bytes().any(|byte| byte.is_ascii_control()),
            "a control character in an option value is never a legitimate Flatpak argument"
        );
        self.args.push(format!("{name}={value}"));
    }

    /// Append a validated application ID as an operand.
    pub(crate) fn app_id(&mut self, app_id: &str) -> Result<(), String> {
        validate_app_id(app_id)?;
        self.operand(app_id);
        Ok(())
    }

    /// Append a validated remote name as an operand.
    pub(crate) fn remote(&mut self, name: &str) -> Result<(), String> {
        validate_remote_name(name)?;
        self.operand(name);
        Ok(())
    }

    /// Append a non-ID operand (for example a validated repository URL).
    pub(crate) fn literal_operand(&mut self, operand: &str) {
        self.operand(operand);
    }

    fn operand(&mut self, operand: &str) {
        if !self.operands_started {
            self.args.push("--".to_owned());
            self.operands_started = true;
        }
        self.args.push(operand.to_owned());
    }

    pub(crate) fn finish(self) -> Vec<String> {
        self.args
    }
}

#[cfg(test)]
mod tests {
    use super::{FlatpakArgs, validate_app_id};

    #[test]
    fn accepts_catalogue_ids_flatpak_accepts() {
        for id in [
            "org.mozilla.firefox",
            "io.gitlab.librewolf-community",
            "org.virt_manager.virt-manager",
            "com.qzandronum.Q-Zandronum",
            "org.DolphinEmu.dolphin-emu",
            "com.github._4lex4.ScanTailor-Advanced",
            "net._86box._86Box",
            "de._0x539.gobby",
            "org.example.-leading-dash",
            "a.b.c",
        ] {
            assert_eq!(validate_app_id(id), Ok(()), "{id}");
        }
        let longest = format!("a{}.b.c", "a".repeat(250));
        assert_eq!(longest.len(), 255);
        assert_eq!(validate_app_id(&longest), Ok(()));
    }

    #[test]
    fn rejects_ids_flatpak_rejects() {
        let overlong = format!("a{}.b.c", "a".repeat(251));
        for id in [
            "",
            "org",
            "org.example",
            "-org.example.App",
            "--reset.example.App",
            "org.exa-mple.App",
            "org-example.Foo.App",
            ".org.example.App",
            "org.example.App.",
            "org..example.App",
            "org.example..",
            "..",
            "org.example.0App",
            "org.9example.App",
            "org.example.App/../x",
            "org.example.App name",
            "org.example.App\n",
            "org.example.App\0",
            "org.example.Äpp",
            "org.example.Ａpp",
            "org.example.App=1",
            "org.example.App\u{200b}",
            overlong.as_str(),
        ] {
            assert!(validate_app_id(id).is_err(), "{id:?}");
        }
    }

    #[test]
    fn dashed_id_is_an_operand_after_the_boundary() {
        let mut args = FlatpakArgs::new("install");
        args.options(["--user", "-y"]);
        args.remote("flathub").unwrap();
        args.app_id("org.example.-reset").unwrap();
        assert_eq!(
            args.finish(),
            [
                "install",
                "--user",
                "-y",
                "--",
                "flathub",
                "org.example.-reset"
            ]
        );
    }
}
