use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::time::Instant;

use crate::accounts::Account;

const LIMIT: usize = 16_384;
const RETENTION: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Resource {
    Interaction,
    Video,
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
struct Key {
    client: [u8; 32],
    resource: Resource,
    id: Arc<str>,
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) struct Owner {
    pub(crate) channel: u32,
    pub(crate) account: Weak<Account>,
    pub(crate) account_id: u32,
    pub(crate) version: u32,
    pub(crate) authorization: [u8; 32],
    pub(crate) prefix: Arc<str>,
    pub(crate) model: Arc<str>,
}

impl Owner {
    fn same_scope(&self, other: &Self) -> bool {
        self.account.ptr_eq(&other.account) && self.channel == other.channel && self.version == other.version
            && self.prefix == other.prefix && self.authorization == other.authorization && self.model == other.model
    }
}

pub(crate) struct Binding {
    pub(crate) owner: Owner,
    key: Key,
    pub(crate) expires: Instant,
}

#[derive(Default)]
struct State {
    by_id: BTreeMap<Key, Arc<Binding>>,
    by_expiry: BTreeSet<(Instant, Key)>,
    reserved: usize,
}

#[derive(Default)]
pub(crate) struct Index(Mutex<State>);

impl Index {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get(&self, client: [u8; 32], resource: Resource, id: &str) -> Option<Arc<Binding>> {
        let key = Key { client, resource, id: id.into() };
        self.lock().by_id.get(&key).filter(|binding| binding.expires > Instant::now()).cloned()
    }

    pub(crate) fn reserve(&self, client: [u8; 32], resource: Resource) -> Option<Reservation<'_>> {
        let mut state = self.lock();
        let now = Instant::now();
        while state.by_expiry.first().is_some_and(|(at, _)| *at <= now) {
            let (_, key) = state.by_expiry.pop_first().expect("expired entry");
            state.by_id.remove(&key);
        }
        if state.by_id.len() + state.reserved >= LIMIT {
            return None;
        }
        state.reserved += 1;
        Some(Reservation { index: self, client, resource })
    }

    pub(crate) fn remove(&self, binding: &Arc<Binding>) {
        let mut state = self.lock();
        if state.by_id.get(&binding.key).is_some_and(|current| Arc::ptr_eq(current, binding)) {
            state.by_id.remove(&binding.key);
            state.by_expiry.remove(&(binding.expires, binding.key.clone()));
        }
    }
}

pub(crate) struct Reservation<'a> {
    index: &'a Index,
    client: [u8; 32],
    resource: Resource,
}

impl Reservation<'_> {
    pub(crate) fn bind(self, id: &str, owner: Owner) -> bool {
        if !valid_id(id) {
            return false;
        }
        let expires = Instant::now() + RETENTION;
        let key = Key { client: self.client, resource: self.resource, id: id.into() };
        let mut state = self.index.lock();
        if let Some(existing) = state.by_id.get(&key) {
            if existing.expires > Instant::now() {
                return existing.owner.same_scope(&owner);
            }
            let until = existing.expires;
            state.by_expiry.remove(&(until, key.clone()));
        }
        state.by_expiry.insert((expires, key.clone()));
        state.by_id.insert(key.clone(), Arc::new(Binding { owner, key, expires }));
        true
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.index.lock().reserved -= 1;
    }
}
