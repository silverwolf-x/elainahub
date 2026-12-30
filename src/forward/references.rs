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
const JOB_TTL: Duration = Duration::from_secs(24 * 60 * 60);
pub(super) const REALTIME_TTL: Duration = Duration::from_secs(60 * 60);

pub(super) type Scope = [u8; 32];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Response,
    File,
    GeminiCache,
    Interaction,
    Video,
    Realtime,
}

impl Kind {
    fn session(self) -> bool {
        matches!(self, Self::Interaction | Self::Video | Self::Realtime)
    }

    fn ttl(self) -> Duration {
        match self {
            Self::Interaction | Self::Video => JOB_TTL,
            Self::Realtime => REALTIME_TTL,
            _ => TTL,
        }
    }
}

pub(super) fn valid_session_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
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
    pub(super) identity: u64,
    pub(super) socket: Option<ws::Binding>,
    pub(super) session: Option<Arc<Session>>,
    /// 建出这个引用的请求。后台任务的账补回给它。
    pub(super) request_id: u64,
}

#[derive(PartialEq, Eq)]
pub(super) struct Session {
    pub(super) model: Arc<str>,
    pub(super) prefix: Arc<str>,
    pub(super) version: u32,
    pub(super) authorization: [u8; 32],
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
            identity: 0,
            socket: None,
            session: None,
            request_id: 0,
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
            && self.login == other.login && self.identity == other.identity
    }

    fn same_binding(&self, other: &Self) -> bool {
        self.same_route(other) && self.socket == other.socket && self.session == other.session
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
    // 已交给客户端的会话和任务引用只按期限或显式删除释放。
    sessions: BTreeSet<(Instant, Key)>,
    reserved: usize,
}

impl Index {
    fn queue(&mut self, kind: Kind) -> &mut BTreeSet<(Instant, Key)> {
        if kind.session() { &mut self.sessions } else { &mut self.expiry }
    }

    fn take(&mut self, key: &Key) -> Option<(Option<Owner>, Instant)> {
        let (owner, until) = self.owned.remove(key)?;
        self.queue(key.1.0).remove(&(until, key.clone()));
        Some((owner, until))
    }

    fn put(&mut self, key: Key, owner: Option<Owner>, until: Instant) {
        self.queue(key.1.0).insert((until, key.clone()));
        self.owned.insert(key, (owner, until));
    }

    fn evict(&mut self) -> Option<()> {
        let (_, key) = self.expiry.pop_first()?;
        self.owned.remove(&key);
        Some(())
    }

    fn sweep(&mut self, now: Instant) {
        for queue in [&mut self.expiry, &mut self.sessions] {
            while queue.first().is_some_and(|(until, _)| *until <= now) {
                let (_, key) = queue.pop_first().expect("an expired reference");
                self.owned.remove(&key);
            }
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
        index.sweep(now);
        if index.sessions.len() + index.reserved + ids.len() > CAPACITY {
            return Err(Said::new("error.session_capacity"));
        }
        let mut conflict = false;
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            let mut owner = owner.clone();
            if id.0 != Kind::Response {
                owner.socket = None;
            }
            let key = Key(scope, id);
            let conflicted = index.take(&key).is_some_and(|(old, _)|
                old.as_ref().is_none_or(|old| !old.same_binding(&owner)));
            conflict |= conflicted;
            entries.push((key, (!conflicted).then_some(owner)));
        }
        while index.owned.len() + index.reserved + entries.len() > CAPACITY {
            index.evict().expect("an evictable reference");
        }
        for (key, owner) in entries {
            let until = now + key.1.0.ttl();
            index.put(key, owner, until);
        }
        if conflict { Err(Said::new("attempt.reference_conflict")) } else { Ok(()) }
    }

    pub(super) fn reserve(self: &Arc<Self>, scope: Scope, kind: Kind) -> Option<Reservation> {
        debug_assert!(kind.session());
        let mut index = self.lock();
        index.sweep(Instant::now());
        if index.owned.len() + index.reserved >= CAPACITY {
            index.evict()?;
        }
        index.reserved += 1;
        Some(Reservation { index: Some(self.clone()), scope, kind })
    }

    pub(super) fn remove_session(&self, scope: Scope, reference: &Reference, bound: &Bound) {
        let mut index = self.lock();
        let key = Key(scope, reference.clone());
        if let Some((Some(owner), _)) = index.owned.get(&key)
            && let (Some(current), Some(bound)) = (&owner.session, &bound.owner.session)
            && Arc::ptr_eq(current, bound)
        {
            index.take(&key);
        }
    }
}

pub(super) struct Reservation {
    index: Option<Arc<References>>,
    scope: Scope,
    kind: Kind,
}

pub(super) enum BindError {
    Invalid,
    Conflict { can_cancel: bool },
}

impl Reservation {
    pub(super) fn bind(mut self, reference: &Reference, owner: Owner) -> Result<Bound, BindError> {
        if reference.0 != self.kind || !valid_session_id(&reference.1) {
            return Err(BindError::Invalid);
        }
        let references = self.index.take().expect("an active reservation");
        let mut index = references.lock();
        index.reserved -= 1;
        let key = Key(self.scope, reference.clone());
        let now = Instant::now();
        let until = now + self.kind.ttl();
        if let Some((old, old_until)) = index.owned.get(&key).filter(|(_, until)| *until > now) {
            if let Some(old) = old.as_ref().filter(|old| old.same_binding(&owner)) {
                return Ok(Bound { owner: old.clone(), kind: self.kind, until: Some(*old_until) });
            }
            // 同一服务上的冲突编号可能就是先前已交付的任务。
            let origin = |value: &str| value.parse::<hyper::Uri>().ok().and_then(|uri| uri.authority().cloned());
            let can_cancel = old.as_ref().is_some_and(|old| origin(&old.prefix) != origin(&owner.prefix));
            index.take(&key);
            index.put(key, None, until);
            return Err(BindError::Conflict { can_cancel });
        }
        index.take(&key);
        index.put(key, Some(owner.clone()), until);
        Ok(Bound { owner, kind: self.kind, until: Some(until) })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(index) = &self.index {
            index.lock().reserved -= 1;
        }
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
