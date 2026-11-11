use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use talune_protocol::payloads::{CatalogItem, CatalogPage, CollectionFeedResult};
use talune_protocol::{image_limits, item_types};

const CAPACITY: usize = 512;

#[derive(Default)]
pub struct CollectionCovers {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    covers: HashMap<String, String>,
    order: VecDeque<String>,
}

impl CollectionCovers {
    pub fn remember(&self, page: &CatalogPage) {
        if let Some(item) = page
            .item
            .as_ref()
            .filter(|item| !borrows_track_cover(item, page))
        {
            self.remember_item(item);
        }
        for item in page
            .sections
            .iter()
            .flat_map(|section| section.items.iter())
        {
            self.remember_item(item);
        }
    }

    pub fn remember_feed(&self, feed: &CollectionFeedResult) {
        for entry in &feed.entries {
            self.remember_item(&entry.item);
        }
    }

    pub fn cover_of(&self, item_type: &str, id: &str) -> Option<String> {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state
            .covers
            .get(&key(item_type, id))
            .filter(|image_id| is_live(image_id))
            .cloned()
    }

    fn remember_item(&self, item: &CatalogItem) {
        if item.item_type != item_types::PLAYLIST {
            return;
        }
        let Some(image_id) = item.image_id.as_deref().filter(|id| !id.is_empty()) else {
            return;
        };
        let key = key(&item.item_type, &item.id);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state
            .covers
            .insert(key.clone(), image_id.to_owned())
            .is_none()
        {
            state.order.push_back(key);
        }
        while state.order.len() > CAPACITY {
            if let Some(oldest) = state.order.pop_front() {
                state.covers.remove(&oldest);
            }
        }
    }
}

fn borrows_track_cover(item: &CatalogItem, page: &CatalogPage) -> bool {
    let Some(image_id) = item.image_id.as_deref() else {
        return false;
    };
    page.sections
        .iter()
        .flat_map(|section| section.items.iter())
        .any(|track| {
            track.item_type == item_types::TRACK && track.image_id.as_deref() == Some(image_id)
        })
}

pub fn is_live(image_id: &str) -> bool {
    if image_limits::is_ticket(image_id) {
        return talune_api::image_ticket::global()
            .resolve(image_id)
            .is_some();
    }
    true
}

fn key(item_type: &str, id: &str) -> String {
    format!("{item_type}\u{1f}{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use talune_protocol::payloads::{CatalogSection, CollectionFeedEntry, CollectionFeedResult};

    const SIGNED: &str = "https://images.tidal.com/0/fixture/capa.jpg?token=SYNTHETIC-TOKEN";

    fn playlist(id: &str, image_id: Option<&str>) -> CatalogItem {
        let mut item = CatalogItem::new(item_types::PLAYLIST, id, "Mix");
        item.image_id = image_id.map(str::to_owned);
        item
    }

    fn detail_page(item: CatalogItem) -> CatalogPage {
        let mut page = CatalogPage::new(Vec::new());
        page.item = Some(item);
        page
    }

    fn list_page(items: Vec<CatalogItem>) -> CatalogPage {
        CatalogPage::new(vec![CatalogSection::new(
            "mixes", "mix_list", "Mixes", items,
        )])
    }

    fn track(id: &str, image_id: &str) -> CatalogItem {
        let mut item = CatalogItem::new(item_types::TRACK, id, "Faixa");
        item.image_id = Some(image_id.to_owned());
        item
    }

    fn detail_page_with_tracks(item: CatalogItem, tracks: Vec<CatalogItem>) -> CatalogPage {
        let mut page = CatalogPage::new(vec![CatalogSection::new(
            "tracks", "tracks", "Faixas", tracks,
        )]);
        page.item = Some(item);
        page
    }

    const MIX_ID_LOWER: &str = "016415b1665217ceed218a8b0799db";
    const MIX_ID_UPPER: &str = "002EF4CA065843A952CC93AE430C40";
    const PLAYLIST_UUID: &str = "55b2c563-a238-4ebf-9a45-284fd5fbfa53";

    #[test]
    fn a_detail_page_does_not_replace_the_list_cover_with_its_first_track_cover() {
        for id in [MIX_ID_LOWER, MIX_ID_UPPER, PLAYLIST_UUID] {
            let covers = CollectionCovers::default();
            covers.remember(&list_page(vec![playlist(id, Some("mix/capa"))]));
            covers.remember(&detail_page_with_tracks(
                playlist(id, Some("aa/bb")),
                vec![track("1", "aa/bb"), track("2", "cc/dd")],
            ));
            assert_eq!(
                covers.cover_of(item_types::PLAYLIST, id).as_deref(),
                Some("mix/capa"),
                "{id}"
            );
        }
    }

    #[test]
    fn a_detail_page_whose_cover_is_a_track_cover_remembers_nothing() {
        let covers = CollectionCovers::default();
        covers.remember(&detail_page_with_tracks(
            playlist(MIX_ID_LOWER, Some("cc/dd")),
            vec![track("1", "aa/bb"), track("2", "cc/dd")],
        ));
        assert_eq!(covers.cover_of(item_types::PLAYLIST, MIX_ID_LOWER), None);
    }

    #[test]
    fn a_detail_page_with_its_own_cover_replaces_the_list_cover() {
        let covers = CollectionCovers::default();
        covers.remember(&list_page(vec![playlist(MIX_ID_LOWER, Some("mix/velha"))]));
        covers.remember(&detail_page_with_tracks(
            playlist(MIX_ID_LOWER, Some("mix/nova")),
            vec![track("1", "aa/bb")],
        ));
        assert_eq!(
            covers
                .cover_of(item_types::PLAYLIST, MIX_ID_LOWER)
                .as_deref(),
            Some("mix/nova")
        );
    }

    #[test]
    fn remembers_the_covers_of_playlist_entries_in_a_collection_feed() {
        let covers = CollectionCovers::default();
        let entry = |item: CatalogItem| CollectionFeedEntry {
            occurred_at: "2026-11-01".to_owned(),
            seen: false,
            item,
        };
        covers.remember_feed(&CollectionFeedResult {
            entries: vec![
                entry(playlist(MIX_ID_LOWER, Some("mix/capa"))),
                entry(CatalogItem::new(item_types::ALBUM, "10", "Álbum")),
            ],
            unseen_total: 2,
            images: None,
        });
        assert_eq!(
            covers
                .cover_of(item_types::PLAYLIST, MIX_ID_LOWER)
                .as_deref(),
            Some("mix/capa")
        );
        assert_eq!(covers.cover_of(item_types::ALBUM, "10"), None);
    }

    #[test]
    fn remembers_the_cover_of_a_playlist_detail_page() {
        let covers = CollectionCovers::default();
        covers.remember(&detail_page(playlist("mix-1", Some("aa/bb/cc"))));
        assert_eq!(
            covers.cover_of(item_types::PLAYLIST, "mix-1").as_deref(),
            Some("aa/bb/cc")
        );
    }

    #[test]
    fn remembers_the_covers_of_a_mix_list_section() {
        let covers = CollectionCovers::default();
        covers.remember(&list_page(vec![
            playlist("mix-1", Some("aa/bb/cc")),
            playlist("mix-2", Some("dd/ee/ff")),
        ]));
        assert_eq!(
            covers.cover_of(item_types::PLAYLIST, "mix-2").as_deref(),
            Some("dd/ee/ff")
        );
    }

    #[test]
    fn ignores_items_without_cover_and_other_types() {
        let covers = CollectionCovers::default();
        let mut album = CatalogItem::new(item_types::ALBUM, "mix-1", "Álbum");
        album.image_id = Some("aa/bb/cc".to_owned());
        covers.remember(&list_page(vec![
            playlist("mix-1", None),
            playlist("mix-2", Some("")),
            album,
        ]));
        assert_eq!(covers.cover_of(item_types::PLAYLIST, "mix-1"), None);
        assert_eq!(covers.cover_of(item_types::PLAYLIST, "mix-2"), None);
        assert_eq!(covers.cover_of(item_types::ALBUM, "mix-1"), None);
    }

    #[test]
    fn the_latest_page_replaces_the_remembered_cover() {
        let covers = CollectionCovers::default();
        covers.remember(&detail_page(playlist("mix-1", Some("aa/bb/cc"))));
        covers.remember(&detail_page(playlist("mix-1", Some("dd/ee/ff"))));
        assert_eq!(
            covers.cover_of(item_types::PLAYLIST, "mix-1").as_deref(),
            Some("dd/ee/ff")
        );
    }

    #[test]
    fn a_live_ticket_is_served_and_an_unknown_ticket_is_not() {
        let covers = CollectionCovers::default();
        let live = talune_api::image_ticket::ticket_for(SIGNED).expect("ticket");
        let dead = format!("{}{}", image_limits::TICKET_PREFIX, "0".repeat(32));
        covers.remember(&list_page(vec![
            playlist("mix-1", Some(&live)),
            playlist("mix-2", Some(&dead)),
        ]));
        assert_eq!(
            covers.cover_of(item_types::PLAYLIST, "mix-1").as_deref(),
            Some(live.as_str())
        );
        assert_eq!(covers.cover_of(item_types::PLAYLIST, "mix-2"), None);
    }

    #[test]
    fn the_oldest_cover_is_dropped_past_the_capacity() {
        let covers = CollectionCovers::default();
        let items = (0..=CAPACITY)
            .map(|index| playlist(&format!("mix-{index}"), Some("aa/bb/cc")))
            .collect();
        covers.remember(&list_page(items));
        assert_eq!(covers.cover_of(item_types::PLAYLIST, "mix-0"), None);
        assert!(covers
            .cover_of(item_types::PLAYLIST, &format!("mix-{CAPACITY}"))
            .is_some());
    }

    #[test]
    fn liveness_accepts_public_ids_and_rejects_dead_tickets() {
        assert!(is_live("aa/bb/cc"));
        assert!(!is_live(&format!(
            "{}{}",
            image_limits::TICKET_PREFIX,
            "1".repeat(32)
        )));
    }
}
