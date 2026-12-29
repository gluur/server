//! Who gets a connection when there are many. Nobody waits for a place: when there is none left, somebody else has to go.
//!
//! A connection is a stranger until a request with a login or a token comes over it. Strangers have most places, at most [`EACH`] for one address,
//! and not for long. So somebody who opens connections and says nothing only takes places from themselves. Pages that are open do not count here:
//! after the upgrade they belong to the hub, which has a limit of its own.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::{Instant, sleep_until};

use crate::auth::one_home;

/// Connections of strangers, over all addresses.
const STRANGERS: usize = 40;
/// Connections of strangers from one address. A browser opens 6, and the one that says least is missed least. Behind a proxy or NAT several
/// people share these, and a few browsers with a stream each still work: once logged in, their connections have places of their own, and an open
/// page no longer counts. More would let fewer addresses fill all places of strangers.
const EACH: usize = 8;
/// Kept for people and programs that are logged in, on top of those.
const KNOWN: usize = 24;
/// Of these for one user. More are possible, but they count as strangers when there is no room.
const USER: usize = 8;
/// So long a stranger can stay. It is enough to load the page over a slow network and to log in.
const STAY: Duration = Duration::from_secs(120);
/// Addresses from which somebody was logged in go last.
const FRIENDS: usize = 64;
const REMEMBER: Duration = Duration::from_secs(24 * 3600);

#[derive(Default)]
pub struct Crowd(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    next: u64,
    all: HashMap<u64, One>,
    friends: HashMap<IpAddr, Instant>,
}

struct One {
    from: IpAddr,
    /// `None`: a login came with the last request.
    stranger: Option<Instant>,
    /// Has one of the places for people who are logged in.
    known: Option<String>,
    /// Requests that wait for their answer.
    busy: u32,
    used: bool,
    /// Dropping this ends the connection.
    _stay: oneshot::Sender<()>,
}

/// One connection. Its place is free when this is dropped.
pub struct Place {
    crowd: Arc<Crowd>,
    id: u64,
}

/// A request is being answered.
pub struct Busy(Arc<Place>);

impl Crowd {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new connection. The other half says when it has to go.
    pub fn enter(self: &Arc<Self>, from: IpAddr) -> (Arc<Place>, oneshot::Receiver<()>) {
        let from = one_home(from);
        let mut inner = self.inner();
        if inner.strangers(Some(from)) >= EACH {
            inner.make_room(Some(from));
        } else if inner.strangers(None) >= STRANGERS {
            inner.make_room(None);
        }
        let (stay, go) = oneshot::channel();
        let id = inner.next;
        inner.next += 1;
        let one = One {
            from,
            stranger: Some(Instant::now()),
            known: None,
            busy: 0,
            used: false,
            _stay: stay,
        };
        inner.all.insert(id, one);
        let crowd = self.clone();
        (Arc::new(Place { crowd, id }), go)
    }
}

impl Inner {
    fn strangers(&self, from: Option<IpAddr>) -> usize {
        let all = self.all.values().filter(|o| o.known.is_none());
        all.filter(|o| from.is_none_or(|f| o.from == f)).count()
    }

    /// One stranger goes, from this address or from any.
    fn make_room(&mut self, from: Option<IpAddr>) {
        let mut counts: HashMap<IpAddr, usize> = HashMap::new();
        for o in self.all.values().filter(|o| o.known.is_none()) {
            *counts.entry(o.from).or_default() += 1;
        }
        let all = self.all.iter().filter(|(_, o)| o.known.is_none());
        let first = all
            .filter(|(_, o)| from.is_none_or(|f| o.from == f))
            .min_by_key(|(id, o)| {
                (
                    // Whoever is logged in and has many connections goes after all others.
                    o.stranger.is_none(),
                    self.friends.contains_key(&o.from),
                    Reverse(counts[&o.from]),
                    // One that only waits for the next request is missed least.
                    !(o.used && o.busy == 0),
                    **id,
                )
            });
        if let Some(id) = first.map(|(id, _)| *id) {
            self.all.remove(&id);
        }
    }
}

impl Place {
    /// A request begins. `user`: who is logged in with it.
    pub fn request(self: &Arc<Self>, user: Option<&str>) -> Busy {
        let now = Instant::now();
        let mut inner = self.crowd.inner();
        let inner = &mut *inner;
        let known = inner.all.values().filter_map(|o| o.known.as_deref());
        let (all, mine) = known.fold((0, 0), |(all, mine), u| {
            (all + 1, mine + usize::from(Some(u) == user))
        });
        if let Some(one) = inner.all.get_mut(&self.id) {
            one.busy += 1;
            one.used = true;
            if user.is_none() {
                one.known = None;
                one.stranger.get_or_insert(now);
            } else {
                one.stranger = None;
                if one.known.as_deref() != user {
                    one.known = user
                        .filter(|_| all < KNOWN && mine < USER)
                        .map(str::to_owned);
                }
                inner.friends.insert(one.from, now);
                inner.friends.retain(|_, t| now < *t + REMEMBER);
                if inner.friends.len() > FRIENDS {
                    let oldest = inner.friends.iter().min_by_key(|(_, t)| **t);
                    if let Some(ip) = oldest.map(|(ip, _)| *ip) {
                        inner.friends.remove(&ip);
                    }
                }
            }
        }
        Busy(self.clone())
    }

    /// Ends when this connection was a stranger for too long.
    pub async fn too_long(&self) {
        loop {
            let stranger = self.crowd.inner().all.get(&self.id).map(|o| o.stranger);
            let now = Instant::now();
            let end = match stranger {
                None => return,
                Some(since) => since.unwrap_or(now) + STAY,
            };
            if end <= now {
                return;
            }
            sleep_until(end).await;
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.crowd.inner().all.remove(&self.id);
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(one) = self.0.crowd.inner().all.get_mut(&self.0.id) {
            one.busy -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Entered = (Arc<Place>, oneshot::Receiver<()>);

    fn ip(n: u8) -> IpAddr {
        [192, 0, 2, n].into()
    }

    fn enter(crowd: &Arc<Crowd>, n: u8) -> Entered {
        crowd.enter(ip(n))
    }

    fn stays(e: &mut Entered) -> bool {
        e.1.try_recv() == Err(oneshot::error::TryRecvError::Empty)
    }

    #[tokio::test]
    async fn one_address_only_takes_places_from_itself() {
        let crowd = Arc::<Crowd>::default();
        let mut other = enter(&crowd, 1);
        let mut many: Vec<_> = (0..EACH).map(|_| enter(&crowd, 2)).collect();
        // One that had its answer goes before older ones that wait for theirs.
        let waiting = many[0].0.request(None);
        drop(many[3].0.request(None));
        assert!(many.iter_mut().all(stays));
        many.push(enter(&crowd, 2));
        assert!(!stays(&mut many[3]) && many.iter_mut().map(stays).filter(|s| *s).count() == EACH);
        many.push(enter(&crowd, 2));
        assert!(!stays(&mut many[0]), "then the oldest");
        for _ in 0..200 {
            many.push(enter(&crowd, 2));
        }
        assert!(stays(&mut other));
        assert_eq!(crowd.inner().all.len(), EACH + 1);
        drop((waiting, many));
        assert_eq!(crowd.inner().all.len(), 1);
    }

    #[tokio::test]
    async fn many_addresses_do_not_get_those_of_people_who_are_logged_in() {
        let crowd = Arc::<Crowd>::default();
        let mut mine: Vec<_> = (0..USER + 2)
            .map(|_| {
                let e = enter(&crowd, 1);
                drop(e.0.request(Some("me")));
                e
            })
            .collect();
        let mut next = enter(&crowd, 1);
        let mut strangers: Vec<_> = (0..200).map(|n| enter(&crowd, 2 + n)).collect();
        // Those above the limit for one user, and one that has not said yet who it is, stay too: somebody was logged in from there.
        assert!(mine.iter_mut().all(stays) && stays(&mut next));
        assert_eq!(
            strangers.iter_mut().map(stays).filter(|s| *s).count(),
            STRANGERS - 3
        );
        assert_eq!(crowd.inner().all.len(), STRANGERS + USER);
        // Without the login it is a stranger again.
        drop(mine[0].0.request(None));
        assert_eq!(crowd.inner().strangers(Some(ip(1))), 4);
    }

    #[tokio::test]
    async fn there_is_an_end_to_the_places_for_logins() {
        let crowd = Arc::<Crowd>::default();
        let mut all = Vec::new();
        for user in 0..10 {
            for n in 0..6 {
                let e = enter(&crowd, 10 * user + n);
                drop(e.0.request(Some(&user.to_string())));
                all.push(e);
            }
        }
        let inner = crowd.inner();
        assert_eq!(inner.all.len() - inner.strangers(None), KNOWN);
        assert!(inner.strangers(None) <= STRANGERS && inner.friends.len() <= FRIENDS);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stranger_does_not_stay_and_a_person_does() {
        let crowd = Arc::<Crowd>::default();
        let (stranger, person) = (enter(&crowd, 1), enter(&crowd, 2));
        let start = Instant::now();
        drop(person.0.request(Some("me")));
        // More requests give it no more time.
        tokio::time::sleep(STAY / 2).await;
        drop(stranger.0.request(None));
        stranger.0.too_long().await;
        assert_eq!(start.elapsed(), STAY);
        let day = Duration::from_secs(24 * 3600);
        assert!(
            tokio::time::timeout(day, person.0.too_long())
                .await
                .is_err()
        );
        drop(person.0.request(None));
        let start = Instant::now();
        person.0.too_long().await;
        assert!(start.elapsed() <= 2 * STAY);
    }
}
