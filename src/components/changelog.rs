use std::sync::LazyLock;

use dioxus::prelude::*;
use gloo::utils::window;
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;

use crate::{
    VERSION,
    components::modal_popup::{ModelPopup, Popup, show_popup},
    tracker::{track_external_url, track_internal_url},
};

const RELEASES_URL: &str = "https://github.com/Qrimpuff/hocg-deck-convert/releases";
const LAST_SEEN_VERSION_KEY: &str = "hocg_last_seen_version";
/// How many of the latest releases the popup shows. Older ones are linked on GitHub.
const SHOWN_RELEASES: usize = 10;
/// When the dot started showing for the current version: `<version> <timestamp>`.
const DOT_SINCE_KEY: &str = "hocg_update_dot_since";
/// How many days the dot shows after an update, if the release notes aren't opened.
const DOT_DAYS: i64 = 7;

/// A GitHub release, with its notes already rendered to HTML.
#[derive(Deserialize)]
struct Release {
    tag: String,
    date: Timestamp,
    html: String,
}

/// The latest release notes embedded at build time, newest first. Empty for local builds.
static RELEASES: LazyLock<Vec<Release>> = LazyLock::new(|| {
    include_str!(concat!(env!("OUT_DIR"), "/changelog.jsonl"))
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .take(SHOWN_RELEASES)
        .collect()
});

/// The version whose release notes were last opened. A first visit counts as having seen the
/// current version, so only an update shows the dot. The dot goes away on its own after a while.
static LAST_SEEN_VERSION: GlobalSignal<String> = Signal::global(|| {
    let Some(ls) = local_storage() else {
        return VERSION.into();
    };
    match ls.get_item(LAST_SEEN_VERSION_KEY).ok().flatten() {
        Some(last_seen) if last_seen == VERSION || !dot_expired(&ls) => last_seen,
        _ => {
            save_last_seen_version();
            VERSION.into()
        }
    }
});

fn local_storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn save_last_seen_version() {
    if let Some(ls) = local_storage() {
        let _ = ls.set_item(LAST_SEEN_VERSION_KEY, VERSION);
    }
}

/// Whether the dot for this version has shown long enough, counting from the first visit
/// after the update.
fn dot_expired(ls: &web_sys::Storage) -> bool {
    let now = Timestamp::now();
    let since = ls.get_item(DOT_SINCE_KEY).ok().flatten().and_then(|value| {
        let (version, since) = value.split_once(' ')?;
        if version != VERSION {
            return None;
        }
        since.parse::<Timestamp>().ok()
    });
    match since {
        Some(since) => now.duration_since(since) > SignedDuration::from_hours(24 * DOT_DAYS),
        None => {
            let _ = ls.set_item(DOT_SINCE_KEY, &format!("{VERSION} {now}"));
            false
        }
    }
}

/// Whether the app was updated since the user last opened the release notes.
pub fn has_unseen_changes() -> bool {
    *LAST_SEEN_VERSION.read() != VERSION && RELEASES.iter().any(|r| r.tag == format!("v{VERSION}"))
}

pub fn show_changelog() {
    track_internal_url("What's new");
    *LAST_SEEN_VERSION.write() = VERSION.into();
    save_last_seen_version();
    show_popup(Popup::Changelog);
}

#[component]
pub fn ChangelogPopup(popup_id: usize) -> Element {
    rsx! {
        ModelPopup {
            popup_id,
            title: rsx! { "What's new" },
            content: rsx! {
                div { class: "changelog",
                    for release in RELEASES.iter() {
                        div { class: "block",
                            h2 { class: "title is-5 mb-1",
                                "{release.tag}"
                                if release.tag == format!("v{VERSION}") {
                                    span { class: "tag is-link is-light ml-2",
                                        "Current"
                                    }
                                }
                            }
                            p { class: "help mt-0 mb-2",
                                {release.date.strftime("%B %-d, %Y").to_string()}
                            }
                            div {
                                class: "content",
                                dangerous_inner_html: "{release.html}",
                            }
                        }
                    }
                    p { class: if !RELEASES.is_empty() { "mt-5" },
                        "Older releases are on "
                        a {
                            href: RELEASES_URL,
                            target: "_blank",
                            rel: "noopener",
                            onclick: |_| { track_external_url("GitHub - hocg-deck-convert - releases") },
                            span { class: "icon",
                                i { class: "fa-brands fa-github" }
                            }
                            "GitHub"
                        }
                        "."
                    }
                }
            },
            modal_class: Some("changelog-modal".into()),
        }
    }
}
