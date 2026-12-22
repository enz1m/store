//! Parse boundary and hostile payloads.

use crate::catalog::HttpCatalogSource;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn a_sub_summary_that_does_not_match_its_index_digest_is_not_used() {
    use std::io::Write as _;
    let mut other = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    other.write_all(b"not the indexed summary").unwrap();
    let other = other.finish().unwrap();
    let source = HttpCatalogSource::with_transport(|_| {
        Ok(r#"{"hits":[
            {"app_id":"org.example.Downloads","name":"Example Downloads","project_license":"MIT"}
        ],"page":1,"totalPages":1,"totalHits":1}"#
            .into())
    })
    .with_repo_transport(move |url| {
        Ok(if url.ends_with("/summary.idx") {
            include_bytes!("../../tests/fixtures/repo-summary/summary.idx").to_vec()
        } else {
            other.clone()
        })
    });
    let load = crate::load_catalog_cached(&source, 1_000, None, None, false);
    assert!(load.index.extra_data_pending());
    assert_eq!(load.index.extra_data_apps(), None);
}
