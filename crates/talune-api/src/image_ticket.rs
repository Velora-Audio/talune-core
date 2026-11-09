use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rand::RngCore;
use talune_protocol::image_limits;

pub const TICKET_TTL: Duration = Duration::from_secs(30 * 60);
pub const MAX_TICKETS: usize = 512;
const MAX_SOURCE_URL_LEN: usize = 2048;
const ALLOWED_HOSTS: [&str; 4] = [
    "resources.tidal.com",
    "images.tidal.com",
    "image.tidal.com",
    "sp-image.tidal.com",
];

pub fn allowed_source_url(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_SOURCE_URL_LEN {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let host = url.host_str()?;
    let is_allowed_host = ALLOWED_HOSTS.contains(&host)
        || (host.ends_with(".tidal.com")
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'));
    if url.scheme() != "https"
        || !is_allowed_host
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some()
    {
        return None;
    }
    Some(url.into())
}

struct Entry {
    url: String,
    expires_at: Instant,
}

#[derive(Default)]
struct State {
    by_ticket: HashMap<String, Entry>,
    by_url: HashMap<String, String>,
}

impl State {
    fn remove(&mut self, ticket: &str) {
        if let Some(entry) = self.by_ticket.remove(ticket) {
            self.by_url.remove(&entry.url);
        }
    }

    fn purge_expired(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .by_ticket
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(ticket, _)| ticket.clone())
            .collect();
        for ticket in expired {
            self.remove(&ticket);
        }
    }

    fn evict_oldest(&mut self) {
        let oldest = self
            .by_ticket
            .iter()
            .min_by_key(|(_, entry)| entry.expires_at)
            .map(|(ticket, _)| ticket.clone());
        if let Some(ticket) = oldest {
            self.remove(&ticket);
        }
    }
}

pub struct TicketRegistry {
    ttl: Duration,
    capacity: usize,
    state: Mutex<State>,
}

impl TicketRegistry {
    pub fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            ttl,
            capacity: capacity.max(1),
            state: Mutex::new(State::default()),
        }
    }

    pub fn issue(&self, url: &str) -> String {
        self.issue_at(url, Instant::now())
    }

    pub fn issue_at(&self, url: &str, now: Instant) -> String {
        let mut state = self.lock();
        state.purge_expired(now);
        if let Some(ticket) = state.by_url.get(url).cloned() {
            if let Some(entry) = state.by_ticket.get_mut(&ticket) {
                entry.expires_at = now + self.ttl;
            }
            return ticket;
        }
        while state.by_ticket.len() >= self.capacity {
            state.evict_oldest();
        }
        let ticket = new_ticket();
        state.by_url.insert(url.to_owned(), ticket.clone());
        state.by_ticket.insert(
            ticket.clone(),
            Entry {
                url: url.to_owned(),
                expires_at: now + self.ttl,
            },
        );
        ticket
    }

    pub fn resolve(&self, ticket: &str) -> Option<String> {
        self.resolve_at(ticket, Instant::now())
    }

    pub fn resolve_at(&self, ticket: &str, now: Instant) -> Option<String> {
        let mut state = self.lock();
        let expires_at = state.by_ticket.get(ticket)?.expires_at;
        if expires_at <= now {
            state.remove(ticket);
            return None;
        }
        state.by_ticket.get(ticket).map(|entry| entry.url.clone())
    }

    pub fn len(&self) -> usize {
        self.lock().by_ticket.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

fn new_ticket() -> String {
    let mut bytes = [0u8; image_limits::TICKET_HEX_LEN / 2];
    rand::thread_rng().fill_bytes(&mut bytes);
    let mut ticket = String::from(image_limits::TICKET_PREFIX);
    for byte in bytes {
        ticket.push_str(&format!("{byte:02x}"));
    }
    ticket
}

pub fn global() -> Arc<TicketRegistry> {
    static REGISTRY: OnceLock<Arc<TicketRegistry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| Arc::new(TicketRegistry::new(TICKET_TTL, MAX_TICKETS)))
        .clone()
}

pub fn ticket_for(raw_url: &str) -> Option<String> {
    let url = allowed_source_url(raw_url)?;
    Some(global().issue(&url))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNED: &str = "https://images.tidal.com/0/fixture/path.jpg?token=SYNTHETIC-TOKEN";

    #[test]
    fn allowlist_accepts_only_exact_https_hosts() {
        assert!(allowed_source_url(SIGNED).is_some());
        assert!(allowed_source_url("https://resources.tidal.com/images/a/b/1x1.jpg").is_some());
        for refused in [
            "",
            "   ",
            "http://images.tidal.com/0/a.jpg?token=x",
            "ftp://images.tidal.com/a.jpg",
            "https://evil.example/a.jpg?token=x",
            "https://images.tidal.com.evil.example/a.jpg",
            "https://evil.example/images.tidal.com/a.jpg",
            "https://user:pass@images.tidal.com/a.jpg",
            "https://user@images.tidal.com/a.jpg",
            "https://images.tidal.com@evil.example/a.jpg",
            "https://images.tidal.com:8443/a.jpg",
            "https://images.tidal.com/a.jpg#frag",
            "https://IMAGES.tidal.com.evil.example/a.jpg",
            "https://127.0.0.1/a.jpg",
            "https://localhost/a.jpg",
            "not a url",
            "//images.tidal.com/a.jpg",
        ] {
            assert_eq!(allowed_source_url(refused), None, "{refused}");
        }
        let long = format!("https://images.tidal.com/{}", "a".repeat(2100));
        assert_eq!(allowed_source_url(&long), None);
    }

    #[test]
    fn uppercase_allowed_host_is_normalized() {
        let url = allowed_source_url("https://IMAGES.TIDAL.COM/0/a.jpg?token=x").unwrap();
        assert!(url.starts_with("https://images.tidal.com/"));
    }

    #[test]
    fn ticket_is_opaque_and_well_formed() {
        let registry = TicketRegistry::new(TICKET_TTL, 8);
        let ticket = registry.issue(SIGNED);
        assert!(image_limits::is_ticket(&ticket));
        assert!(!ticket.contains("tidal"));
        assert!(!ticket.contains("SYNTHETIC"));
        assert_eq!(registry.resolve(&ticket).as_deref(), Some(SIGNED));
    }

    #[test]
    fn same_url_reuses_the_ticket_and_new_url_gets_another() {
        let registry = TicketRegistry::new(TICKET_TTL, 8);
        let first = registry.issue(SIGNED);
        let again = registry.issue(SIGNED);
        let other = registry.issue("https://images.tidal.com/0/other.jpg?token=SYNTHETIC-2");
        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_eq!(registry.len(), 2);
    }

    #[test]
    fn expired_ticket_does_not_resolve_and_is_removed() {
        let registry = TicketRegistry::new(Duration::from_secs(60), 8);
        let start = Instant::now();
        let ticket = registry.issue_at(SIGNED, start);
        assert!(registry
            .resolve_at(&ticket, start + Duration::from_secs(59))
            .is_some());
        assert!(registry
            .resolve_at(&ticket, start + Duration::from_secs(60))
            .is_none());
        assert!(registry.is_empty());
        assert!(registry.resolve_at(&ticket, start).is_none());
    }

    #[test]
    fn reissue_renews_the_ttl() {
        let registry = TicketRegistry::new(Duration::from_secs(60), 8);
        let start = Instant::now();
        let ticket = registry.issue_at(SIGNED, start);
        let renewed = registry.issue_at(SIGNED, start + Duration::from_secs(50));
        assert_eq!(ticket, renewed);
        assert!(registry
            .resolve_at(&ticket, start + Duration::from_secs(100))
            .is_some());
    }

    #[test]
    fn unknown_ticket_does_not_resolve() {
        let registry = TicketRegistry::new(TICKET_TTL, 8);
        assert!(registry
            .resolve("t:00112233445566778899aabbccddeeff")
            .is_none());
    }

    #[test]
    fn capacity_evicts_the_oldest_entry() {
        let registry = TicketRegistry::new(Duration::from_secs(600), 2);
        let start = Instant::now();
        let first = registry.issue_at("https://images.tidal.com/0/1.jpg?token=a", start);
        let second = registry.issue_at(
            "https://images.tidal.com/0/2.jpg?token=b",
            start + Duration::from_secs(1),
        );
        let third = registry.issue_at(
            "https://images.tidal.com/0/3.jpg?token=c",
            start + Duration::from_secs(2),
        );
        let probe = start + Duration::from_secs(3);
        assert_eq!(registry.len(), 2);
        assert!(registry.resolve_at(&first, probe).is_none());
        assert!(registry.resolve_at(&second, probe).is_some());
        assert!(registry.resolve_at(&third, probe).is_some());
        let again = registry.issue_at("https://images.tidal.com/0/1.jpg?token=a", probe);
        assert_ne!(again, first);
    }

    #[test]
    fn zero_capacity_still_holds_one_entry() {
        let registry = TicketRegistry::new(TICKET_TTL, 0);
        let ticket = registry.issue(SIGNED);
        assert!(registry.resolve(&ticket).is_some());
    }

    #[test]
    fn ticket_for_refuses_hosts_outside_the_allowlist() {
        assert!(ticket_for("https://evil.example/a.jpg?token=x").is_none());
        let ticket = ticket_for(SIGNED).unwrap();
        assert_eq!(global().resolve(&ticket).as_deref(), Some(SIGNED));
    }
}
