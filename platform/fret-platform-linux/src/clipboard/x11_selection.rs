use crate::worker::lock_recover;
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

pub(super) struct Offer {
    pub(super) target: u32,
    pub(super) bytes: Arc<[u8]>,
}

type Formats = Arc<[Arc<Offer>]>;

struct OfferGeneration {
    sequence: u64,
    offer: Formats,
}

#[derive(Default)]
struct OfferState {
    active: Option<OfferGeneration>,
    pending: Option<OfferGeneration>,
    clear_pending: bool,
}

#[derive(Default)]
pub(super) struct PublishedOffer {
    state: Mutex<OfferState>,
    settled: Condvar,
}

// Ownership checks run without the mutex. Unwinding there must also wake
// requests waiting for the in-flight generation, even without poisoning.
struct PendingClaim<'a>(&'a PublishedOffer);

impl Drop for PendingClaim<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.cancel();
        }
    }
}

impl PublishedOffer {
    pub(super) fn cancel(&self) {
        *lock_recover(&self.state) = OfferState::default();
        self.settled.notify_all();
    }

    pub(super) fn claim<E, Check: FnOnce() -> Result<(), E>>(
        &self,
        next: Formats,
        start_claim: impl FnOnce() -> Result<(u64, Check), E>,
        mut owns_selection: impl FnMut() -> Result<bool, E>,
    ) -> Result<bool, E> {
        let check = {
            let mut state = lock_recover(&self.state);
            // Register the SetSelectionOwner sequence before the worker can see its events.
            let (sequence, check) = start_claim()?;
            state.pending = Some(OfferGeneration {
                sequence,
                offer: next,
            });
            check
        };
        let _pending = PendingClaim(self);
        let claimed = check().and_then(|()| owns_selection());
        let mut rechecked = None;
        loop {
            let mut state = lock_recover(&self.state);
            if std::mem::take(&mut state.clear_pending) {
                // A clear can arrive after the ownership reply.
                drop(state);
                rechecked = Some(owns_selection());
                continue;
            }
            let lost = rechecked
                .as_ref()
                .is_some_and(|result| !matches!(result, Ok(true)));
            let result = claimed.and_then(|initial| rechecked.unwrap_or(Ok(initial)));
            let pending = state.pending.take();
            match &result {
                Ok(true) => state.active = pending,
                Ok(false) => state.active = None,
                Err(_) if lost => state.active = None,
                Err(_) => {}
            }
            self.settled.notify_all();
            return result;
        }
    }

    pub(super) fn clear(&self, lost_selection: impl FnOnce() -> bool) {
        let cleared = {
            let mut state = lock_recover(&self.state);
            if state.pending.is_some() {
                state.clear_pending = true;
                None
            } else {
                state.active.as_ref().map(|active| active.sequence)
            }
        };
        if let Some(cleared) = cleared
            && lost_selection()
        {
            let mut state = lock_recover(&self.state);
            if state.pending.is_some() {
                state.clear_pending = true;
            } else if state
                .active
                .as_ref()
                .is_some_and(|current| current.sequence == cleared)
            {
                state.active = None;
            }
        }
    }

    pub(super) fn for_request(&self, sequence: u64) -> Option<Formats> {
        // A request for the in-flight generation can arrive before ownership is confirmed.
        let state = self
            .settled
            .wait_while(lock_recover(&self.state), |state| {
                state
                    .pending
                    .as_ref()
                    .is_some_and(|pending| sequence >= pending.sequence)
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = state.active.as_ref()?;
        (sequence >= active.sequence).then(|| Arc::clone(&active.offer))
    }
}

#[test]
fn poisoned_offer_can_still_publish_serve_and_clear() {
    let published = PublishedOffer::default();
    let offer: Formats = Arc::from([Arc::new(Offer {
        target: 1,
        bytes: Arc::from([42]),
    })]);
    let publish = || {
        published.claim(
            Arc::clone(&offer),
            || Ok((1, || Ok::<(), ()>(()))),
            || Ok(true),
        )
    };
    assert_eq!(publish(), Ok(true));
    let panic = std::panic::catch_unwind(|| {
        let _state = published.state.lock().unwrap();
        panic!("simulated backend failure");
    });
    assert!(panic.is_err() && published.state.is_poisoned());
    assert!(Arc::ptr_eq(&published.for_request(1).unwrap(), &offer));
    published.clear(|| true);
    assert!(published.for_request(1).is_none());
    assert_eq!(publish(), Ok(true));
    assert!(Arc::ptr_eq(&published.for_request(1).unwrap(), &offer));
}

#[test]
fn panicking_ownership_check_releases_pending_requests() {
    let published = PublishedOffer::default();
    let panic = std::panic::catch_unwind(|| {
        let _ = published.claim(
            Arc::from([Arc::new(Offer {
                target: 1,
                bytes: Arc::from([42]),
            })]),
            || Ok((1, || Ok::<(), ()>(()))),
            || panic!("ownership check failed"),
        );
    });
    assert!(panic.is_err());
    assert!(lock_recover(&published.state).pending.is_none());
    assert!(published.for_request(1).is_none());
}

#[test]
fn selection_clear_during_claim_rechecks_the_owner_before_finalizing() {
    for still_owns_selection in [false, true] {
        let published = PublishedOffer::default();
        let next: Formats = Arc::from([Arc::new(Offer {
            target: 1,
            bytes: Arc::from([42]),
        })]);
        let mut queries = 0;
        let claimed = published
            .claim(
                Arc::clone(&next),
                || Ok((1, || Ok::<(), ()>(()))),
                || {
                    assert!(published.state.try_lock().unwrap().pending.is_some());
                    queries += 1;
                    match queries {
                        1 => {
                            // Model the service receiving a clear just after the ownership reply.
                            published.clear(|| panic!("claiming thread verifies ownership"));
                            Ok(true)
                        }
                        2 => Ok(still_owns_selection),
                        _ => panic!("unexpected ownership query"),
                    }
                },
            )
            .unwrap();
        assert_eq!(queries, 2);
        assert_eq!(claimed, still_owns_selection);
        let active = published.for_request(1);
        assert_eq!(active.is_some(), still_owns_selection);
        if let Some(active) = active {
            assert!(Arc::ptr_eq(&active, &next));
        }
        let state = published.state.lock().unwrap();
        assert!(state.pending.is_none() && !state.clear_pending);
    }
}

#[test]
fn clipboard_requests_keep_their_generation_across_claim_commit_and_rollback() {
    for succeeds in [false, true] {
        let published = PublishedOffer::default();
        let original: Formats = Arc::from([Arc::new(Offer {
            target: 1,
            bytes: Arc::from([11]),
        })]);
        let replacement: Formats = Arc::from([Arc::new(Offer {
            target: 1,
            bytes: Arc::from([22]),
        })]);
        assert!(
            published
                .claim(
                    Arc::clone(&original),
                    || Ok((10, || Ok::<(), ()>(()))),
                    || Ok(true)
                )
                .unwrap()
        );

        let result = published.claim(
            Arc::clone(&replacement),
            || {
                Ok((20, || {
                    let queued_request = published.for_request(19).unwrap();
                    assert!(Arc::ptr_eq(&queued_request, &original));
                    succeeds.then_some(()).ok_or(())
                }))
            },
            || Ok(true),
        );
        if succeeds {
            assert_eq!(result, Ok(true));
            assert!(published.for_request(19).is_none());
            assert!(Arc::ptr_eq(
                &published.for_request(20).unwrap(),
                &replacement
            ));
        } else {
            assert_eq!(result, Err(()));
            assert!(Arc::ptr_eq(&published.for_request(19).unwrap(), &original));
            assert!(Arc::ptr_eq(&published.for_request(20).unwrap(), &original));
        }
    }
}

pub(super) struct Transfer {
    pub(super) offer: Arc<Offer>,
    sent: usize,
    pub(super) last_progress: Instant,
}

impl Transfer {
    pub(super) fn next_chunk(&mut self, size: usize) -> &[u8] {
        let start = self.sent;
        self.sent = start.saturating_add(size).min(self.offer.bytes.len());
        &self.offer.bytes[start..self.sent]
    }
}

const MAX_INCR_TRANSFERS: usize = 16;
pub(super) type Transfers = VecDeque<((u32, u32), Transfer)>;
const INCR_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn reap_transfers(
    transfers: &mut Transfers,
    now: Instant,
    mut stop_watching: impl FnMut(&Transfers, u32),
) {
    let mut index = 0;
    while let Some(&((window, _), ref transfer)) = transfers.get(index) {
        if now.duration_since(transfer.last_progress) >= INCR_IDLE_TIMEOUT {
            transfers.remove(index);
            stop_watching(transfers, window);
        } else {
            index += 1;
        }
    }
}

pub(super) fn admit_transfer(
    transfers: &mut Transfers,
    key: (u32, u32),
    offer: Arc<Offer>,
    now: Instant,
    start: impl FnOnce(&Transfers, &Offer) -> bool,
) -> bool {
    if transfers.len() >= MAX_INCR_TRANSFERS || !start(transfers, &offer) {
        return false;
    }
    transfers.push_back((
        key,
        Transfer {
            offer,
            sent: 0,
            last_progress: now,
        },
    ));
    true
}

#[test]
fn incr_rejects_the_seventeenth_request_until_an_existing_transfer_is_idle() {
    let now = Instant::now();
    let mut transfers = Transfers::new();
    let offer = Arc::new(Offer {
        target: 1,
        bytes: Arc::from([1, 2, 3, 4]),
    });
    for window in 1..=16 {
        assert!(admit_transfer(
            &mut transfers,
            (window, 1),
            Arc::clone(&offer),
            now,
            |_, _| true
        ));
    }
    let progress = now + INCR_IDLE_TIMEOUT / 2;
    for (_, transfer) in &mut transfers {
        assert_eq!(transfer.offer.target, 1);
        assert_eq!(transfer.next_chunk(2), [1, 2]);
        transfer.last_progress = progress;
    }
    let later = now + INCR_IDLE_TIMEOUT;
    reap_transfers(&mut transfers, later, |_, _| {
        panic!("active transfer retired")
    });
    let accepted = admit_transfer(
        &mut transfers,
        (17, 1),
        Arc::clone(&offer),
        later,
        |_, _| panic!("a full queue must reject before touching the requestor's property"),
    );
    assert!(!accepted);
    assert_eq!(transfers.len(), 16);
    let (key, transfer) = transfers.front_mut().unwrap();
    assert_eq!(*key, (1, 1));
    assert_eq!(transfer.next_chunk(2), [3, 4]);
    assert!(transfer.next_chunk(2).is_empty());

    transfers[1].1.last_progress = now;
    let mut retired = Vec::new();
    reap_transfers(&mut transfers, later, |_, window| retired.push(window));
    assert_eq!(retired, [2]);
    assert!(admit_transfer(
        &mut transfers,
        (17, 1),
        offer,
        later,
        |_, _| true
    ));
    assert_eq!(transfers.len(), 16);
}
