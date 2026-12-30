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
        let mut owner = Self::route(&pick.account, &pick.prefix, pick.protocol, login);
        owner.socket = socket;
        owner
    }

    pub(crate) fn route(account: &Arc<Account>, prefix: &Arc<str>, protocol: Protocol, login: u64) -> Self {
        Self {
            account: Arc::downgrade(account),
            prefix: prefix.clone(),
            protocol,
            login: if account.kind == AccountKind::ClientLogin { login } else { 0 },
            socket: None,
        }
    }

    pub(super) fn codex_login(&self) -> bool {
        self.protocol == Protocol::Responses
            && self.account.upgrade().is_some_and(|account|
                matches!(account.kind, AccountKind::Codex | AccountKind::ClientLogin))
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
    pub(super) until: Option<Instant>,
}

impl Bound {
    pub(super) fn accepts(&self, account: &Account) -> bool {
        match self.until {
            Some(until) => Instant::now() < until && account.accepts_reference(crate::now_ms()),
            None => !account.is_stopped(),
        }
    }
}

#[derive(Default)]
struct Index {
    // 冲突的键保留到期时间，续接时无法选到其中任一账号。
    owned: BTreeMap<Key, (Option<Owner>, Instant)>,
    expiry: BTreeSet<(Instant, Key)>,
}

impl Index {
    fn evict_first(&mut self) {
        let (_, key) = self.expiry.pop_first().expect("the reference index is not empty");
        self.owned.remove(&key);
    }

    fn sweep(&mut self, now: Instant) {
        while self.expiry.first().is_some_and(|(until, _)| *until <= now) {
            self.evict_first();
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
            let Some((owner, until)) = index.owned.get(&Key(scope, (*kind, id.clone()))) else { continue };
            if *until <= now {
                continue;
            }
            let owner = owner.as_ref().ok_or(*kind)?;
            if let Some(bound) = &mut bound {
                if !bound.owner.same_route(owner)
                    || matches!((bound.owner.socket, owner.socket), (Some(a), Some(b)) if a != b)
                {
                    return Err(*kind);
                }
                bound.owner.socket = bound.owner.socket.or(owner.socket);
                bound.until = Some(bound.until.map_or(*until, |old| old.min(*until)));
                if *kind == Kind::Response {
                    bound.kind = *kind;
                }
            } else {
                bound = Some(Bound { owner: owner.clone(), kind: *kind, until: Some(*until) });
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
        let mut conflict = false;
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            let mut owner = owner.clone();
            if id.0 != Kind::Response {
                owner.socket = None;
            }
            let key = Key(scope, id);
            let conflicted = if let Some((old, until)) = index.owned.remove(&key) {
                index.expiry.remove(&(until, key.clone()));
                until > now && old.as_ref().is_none_or(|old| !old.same_route(&owner) || old.socket != owner.socket)
            } else {
                false
            };
            conflict |= conflicted;
            entries.push((key, (!conflicted).then_some(owner)));
        }
        while index.owned.len() + entries.len() > CAPACITY {
            index.evict_first();
        }
        let until = now + TTL;
        for (key, owner) in entries {
            index.owned.insert(key.clone(), (owner, until));
            index.expiry.insert((until, key));
        }
        if conflict { Err(Said::new("attempt.reference_conflict")) } else { Ok(()) }
    }
}

pub(super) struct Publish {
    pub(super) index: Arc<References>,
    pub(super) scope: Scope,
    pub(super) owner: Owner,
    pub(super) request_id: u64,
    pub(super) pending: BTreeSet<Reference>,
}

impl Publish {
    pub(super) fn response(&mut self, raw: &[u8], completed_event: bool) {
        match Self::response_ids(raw, completed_event) {
            Ok(ids) => self.pending = ids,
            Err(reason) => self.warn(reason),
        }
    }

    pub(super) fn commit(mut self) {
        let ids = std::mem::take(&mut self.pending);
        if !ids.is_empty() && let Err(reason) = self.index.record(self.scope, ids, &self.owner) {
            self.warn(reason);
        }
    }

    pub(super) fn warn(&self, reason: Said) {
        log::warn!("请求 {} 的引用登记有缺失：{}", self.request_id, reason.text(crate::said::DEFAULT));
    }

    fn response_ids(raw: &[u8], completed_event: bool) -> Result<BTreeSet<Reference>, Said> {
        let response: serde_json::Value = serde_json::from_slice(raw)
            .map_err(|_| Said::new("attempt.bad_reference_reply"))?;
        if !response.is_object() {
            return Err(Said::new("attempt.bad_reference_reply"));
        }
        let status = &response["status"];
        let completed = status.as_str() == Some("completed") || status.is_null() && completed_event;
        if !completed || !response["error"].is_null() {
            return Ok(BTreeSet::new());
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
        Ok(ids)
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
