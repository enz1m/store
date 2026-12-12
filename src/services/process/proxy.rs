//! Flatpak accepts one HTTPS proxy per invocation. Resolve both catalogue
//! origins before starting a transaction that may also fetch a runtime.
use std::time::Duration;

pub(super) fn automatic() -> Option<(String, String)> {
    let bus = zbus::blocking::connection::Builder::session()
        .ok()?
        .method_timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    let resolver = zbus::blocking::Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.ProxyResolver",
    )
    .ok()?;
    let mut routes = Vec::new();
    for repo in [
        super::super::ENZIMOS_REPOSITORY,
        super::super::FLATHUB_REPOSITORY,
    ] {
        let answers: Vec<String> = resolver.call("Lookup", &(repo.url,)).ok()?;
        routes.push((
            repo.url.strip_prefix("https://")?.split('/').next()?,
            answers.into_iter().next()?,
        ));
    }
    environment(&routes)
}

fn environment(routes: &[(&str, String)]) -> Option<(String, String)> {
    let mut proxy = String::new();
    let mut bypass = Vec::new();
    for (host, route) in routes {
        if route == "direct://" {
            bypass.push(*host);
            continue;
        }
        let address = route.strip_prefix("http://")?.trim_end_matches('/');
        if address.is_empty()
            || address.contains(['/', '@', '#', '?'])
            || address.chars().any(char::is_whitespace)
        {
            return None;
        }
        if !proxy.is_empty() && proxy != *route {
            return None;
        }
        proxy.clone_from(route);
    }
    Some((proxy, bypass.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_exceptions_survive_a_shared_transaction() {
        let routes = [
            ("one.test", "direct://".into()),
            ("two.test", "http://proxy.test:8080".into()),
        ];
        assert_eq!(
            environment(&routes),
            Some(("http://proxy.test:8080".into(), "one.test".into()))
        );
        assert!(
            environment(&[
                ("one.test", "http://one:80".into()),
                ("two.test", "http://two:80".into())
            ])
            .is_none()
        );
    }
}
