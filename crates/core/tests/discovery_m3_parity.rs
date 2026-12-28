//! Rule 8's shared HTML advertisements through desktop discovery (F04).

use std::{collections::BTreeMap, fs, future::ready, path::Path, sync::Arc};

use clipperfeed_core::discovery::{DiscoveryService, FetchedPage};
use serde::Deserialize;

type Candidate = (String, String, Option<String>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    url: String,
    expected: Expectations,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Expectations {
    Shared(Vec<Candidate>),
    Split(SplitExpectations),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SplitExpectations {
    cause: SplitCause,
    f04: Vec<Candidate>,
    f06: Vec<Candidate>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum SplitCause {
    Comment,
    TitleEntity,
}

#[tokio::test]
async fn public_discovery_matches_the_shared_m3_fixture_table() {
    let fixtures: BTreeMap<String, Fixture> =
        serde_json::from_str(include_str!("fixtures/discovery/m3-parity.json"))
            .expect("invalid M3 parity fixture table");
    let fixture_count = fixtures.len();
    assert_eq!(fixture_count, 29, "expected 29 M3 parity fixtures");
    for name in [
        "page-base-custom-element.html",
        "page-script-data-link.html",
        "page-style-text.html",
        "page-quoted-meta-base.html",
        "page-quoted-meta-link.html",
        "page-quoted-non-meta-attributes.html",
        "page-title-text.html",
        "page-textarea-text.html",
        "page-html-cdata-looking-text.html",
        "page-svg-cdata-text.html",
        "page-svg-unquoted-terminal-slash.html",
        "page-mathml-unquoted-terminal-slash.html",
        "page-svg-genuine-self-close.html",
        "page-tag-unquoted-quote-boundary.html",
        "page-pi-looking-text.html",
    ] {
        assert!(
            matches!(
                fixtures.get(name),
                Some(Fixture {
                    expected: Expectations::Shared(_),
                    ..
                })
            ),
            "{name}: missing common fixture"
        );
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/discovery");
    let mut splits = 0;

    for (name, fixture) in fixtures {
        let split_cause = match name.as_str() {
            "page-commented-alternate.html"
            | "page-commented-duplicate.html"
            | "page-commented-base.html" => Some(SplitCause::Comment),
            "page-escaped-title.html" | "page-numeric-title.html" => Some(SplitCause::TitleEntity),
            _ => None,
        };
        let expected = match (fixture.expected, split_cause) {
            (Expectations::Shared(candidates), None) => candidates,
            (Expectations::Split(split), Some(cause)) => {
                assert_eq!(split.cause, cause, "{name}: invalid fixture split cause");
                assert_ne!(split.f04, split.f06, "{name}: fixture split must differ");
                splits += 1;
                split.f04
            }
            _ => panic!("{name}: missing or misplaced fixture split"),
        };

        let response = FetchedPage {
            status: 200,
            body: fs::read(root.join(&name)).unwrap_or_else(|err| panic!("{name}: {err}")),
            content_type: Some("text/html; charset=utf-8".into()),
            final_url: fixture.url.clone(),
        };
        let service = DiscoveryService::with_fetcher(Arc::new(move |url| {
            assert_eq!(url, response.final_url);
            Box::pin(ready(Ok(response.clone())))
        }));
        let candidates = service
            .discover(&fixture.url)
            .await
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!(
            candidates.iter().all(|candidate| !candidate.validated),
            "{name}: expected HTML advertisements, got {candidates:?}"
        );
        let actual: Vec<_> = candidates
            .into_iter()
            .map(|candidate| (candidate.url, candidate.format, candidate.title))
            .collect();
        assert_eq!(actual, expected, "{name}: F04 candidate tuples");
    }
    assert_eq!(splits, 5, "expected five M3 fixture splits");
    assert_eq!(fixture_count - splits, 24, "expected 24 common M3 fixtures");
}
