use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::time::Instant;

use crate::accounts::Account;
use crate::forward::ws;
use crate::routing::route::Pick;
use crate::said::Said;
use crate::types::{AccountKind, Protocol};

pub(super) const MAX_IDS: usize = 64;
pub(super) const MAX_ID_BYTES: usize = 512;
const CAPACITY: usize = 16_384;
const TTL: Duration = Duration::from_secs(30 * 60);

pub(super) type Scope = [u8; 32];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Response,
    File,
    GeminiCache,
}

pub(crate) type Reference = (Kind, Arc<str>);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key(Scope, Reference);

#[derive(Clone)]
pub(crate) struct Owner {
    account: Weak<Account>,
    prefix: Arc<str>,
    protocol: Protocol,
    login: u64,
    pub(super) socket: Option<ws::Binding>,
}

impl Owner {
    pub(super) fn new(pick: &Pick, login: u64, socket: Option<ws::Binding>) -> Self {
        Self {
            account: Arc::downgrade(&pick.account),
            prefix: pick.prefix.clone(),
            protocol: pick.protocol,
            login: if pick.account.kind == AccountKind::ClientLogin { login } else { 0 },
            socket,
        }
    }

    pub(crate) fn matches(&self, account: &Arc<Account>, prefix: &str, protocol: Protocol, login: u64) -> bool {
        self.account.as_ptr() == Arc::as_ptr(account) && self.prefix.as_ref() == prefix && self.protocol == protocol
            && (account.kind != AccountKind::ClientLogin || self.login == login)
    }

    fn same_route(&self, other: &Self) -> bool {
        self.account.ptr_eq(&other.account) && self.prefix == other.prefix && self.protocol == other.protocol
            && self.login == other.login
    }
}

pub(super) struct Bound {
    pub(super) owner: Owner,
    pub(super) kind: Kind,
    pub(super) until: Instant,
}

#[derive(Default)]
struct Index {
    owned: BTreeMap<Key, (Owner, Instant)>,
    expiry: BTreeSet<(Instant, Key)>,
}

impl Index {
    fn sweep(&mut self, now: Instant) {
        while self.expiry.first().is_some_and(|(until, _)| *until <= now) {
            let (_, key) = self.expiry.pop_first().expect("an expired key exists");
            self.owned.remove(&key);
        }
    }
}

#[derive(Default)]
pub(crate) struct References(Mutex<Index>);

impl References {
    fn lock(&self) -> MutexGuard<'_, Index> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn sweep(&self) {
        self.lock().sweep(Instant::now());
    }

    pub(super) fn resolve(&self, scope: Scope, ids: &[Reference]) -> Result<Option<Bound>, Kind> {
        let index = self.lock();
        let now = Instant::now();
        let mut bound: Option<Bound> = None;
        for (kind, id) in ids {
            let (owner, until) = index.owned.get(&Key(scope, (*kind, id.clone()))).ok_or(*kind)?;
            if *until <= now {
                return Err(*kind);
            }
            if let Some(bound) = &mut bound {
                if !bound.owner.same_route(owner)
                    || matches!((bound.owner.socket, owner.socket), (Some(a), Some(b)) if a != b)
                {
                    return Err(*kind);
                }
                bound.owner.socket = bound.owner.socket.or(owner.socket);
                bound.until = bound.until.min(*until);
                if *kind == Kind::Response {
                    bound.kind = *kind;
                }
            } else {
                bound = Some(Bound { owner: owner.clone(), kind: *kind, until: *until });
            }
        }
        Ok(bound)
    }

    fn record(&self, scope: Scope, ids: BTreeSet<Reference>, owner: &Owner) -> Result<(), Said> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut index = self.lock();
        let now = Instant::now();
        let mut new = 0;
        for id in &ids {
            match index.owned.get(&Key(scope, id.clone())) {
                Some((old, until)) if *until > now
                    && (!old.same_route(owner) || id.0 == Kind::Response && old.socket != owner.socket) =>
                {
                    return Err(Said::new("attempt.reference_conflict"));
                }
                Some(_) => {}
                None => new += 1,
            }
        }
        if new > CAPACITY - index.owned.len() {
            return Err(Said::new("attempt.reference_full"));
        }
        let until = now + TTL;
        for id in ids {
            let mut owner = owner.clone();
            if id.0 != Kind::Response {
                owner.socket = None;
            }
            let key = Key(scope, id);
            if let Some((_, old)) = index.owned.insert(key.clone(), (owner, until)) {
                index.expiry.remove(&(old, key.clone()));
            }
            index.expiry.insert((until, key));
        }
        Ok(())
    }
}

pub(super) struct Publish {
    pub(super) index: Arc<References>,
    pub(super) scope: Scope,
    pub(super) owner: Owner,
}

impl Publish {
    pub(super) fn response(&self, raw: &[u8]) -> Result<(), Said> {
        let response: serde_json::Value = serde_json::from_slice(raw)
            .map_err(|error| Said::new("error.detail").with("detail", error.to_string()))?;
        if !response.is_object() {
            return Err(Said::new("attempt.bad_reference_reply"));
        }
        if !response["error"].is_null() || matches!(response["status"].as_str(), Some("failed" | "cancelled" | "canceled")) {
            return Ok(());
        }
        let mut ids = BTreeSet::new();
        if let Some(id) = response["id"].as_str() {
            Self::add(&mut ids, Kind::Response, id)?;
        }
        for item in response["output"].as_array().into_iter().flatten() {
            for part in item["content"].as_array().into_iter().flatten() {
                for annotation in part["annotations"].as_array().into_iter().flatten() {
                    if matches!(annotation["type"].as_str(), Some("file_citation" | "file_path"))
                        && let Some(id) = annotation["file_id"].as_str()
                    {
                        Self::add(&mut ids, Kind::File, id)?;
                    }
                }
            }
        }
        self.index.record(self.scope, ids, &self.owner)
    }

    fn add(ids: &mut BTreeSet<Reference>, kind: Kind, id: &str) -> Result<(), Said> {
        if id.is_empty() || id.len() > MAX_ID_BYTES {
            return Err(Said::new("attempt.bad_reference_reply"));
        }
        ids.insert((kind, id.into()));
        if ids.len() > MAX_IDS {
            return Err(Said::new("attempt.bad_reference_reply"));
        }
        Ok(())
    }
}
