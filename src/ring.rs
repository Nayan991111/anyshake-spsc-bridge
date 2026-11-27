//! Bounded, wait-free single-producer single-consumer (SPSC) ring buffer.
//!
//! The single-producer / single-consumer discipline is enforced by the type
//! system: [`channel`] returns exactly one [`Producer`] and one [`Consumer`],
//! neither is `Clone`, and both operations take `&mut self`. Each side keeps a
//! private copy of its own cursor plus a cached copy of the remote cursor, so
//! the shared atomics are only touched when the cached view says the ring is
//! full (producer) or empty (consumer).
//!
//! Cursors are free-running `usize` counters; the slot index is
//! `cursor & (N - 1)`. Occupancy is `head.wrapping_sub(tail)`, which lets the
//! ring hold all `N` elements without a sacrificial empty slot.
//!
//! Memory ordering: the producer writes the slot, then publishes `head` with
//! `Release`; the consumer reads `head` with `Acquire` before reading the slot.
//! Symmetrically the consumer publishes `tail` with `Release` after moving the
//! value out, and the producer reads `tail` with `Acquire` before reusing the
//! slot. Every slot access is therefore ordered by a release/acquire pair.

use core::cell::UnsafeCell;
use core::fmt;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Pads and aligns a value to a cache-line-pair boundary.
///
/// 128 bytes on x86-64 (the L2 spatial prefetcher pulls 64-byte lines in
/// adjacent pairs) and on AArch64 (Apple M-series cores use 128-byte lines);
/// 64 bytes elsewhere, e.g. 32-bit ARM.
#[cfg_attr(any(target_arch = "x86_64", target_arch = "aarch64"), repr(align(128)))]
#[cfg_attr(
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    repr(align(64))
)]
struct CachePadded<T>(T);

struct Shared<T, const N: usize> {
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
}

// SAFETY: slots are only accessed through the unique Producer, which writes
// only slots outside [tail, head), and the unique Consumer, which reads only
// slots inside [tail, head); release/acquire on the cursors orders every
// write before its read and every read before the slot is reused.
// Values cross threads, so T must be Send; no &T is ever shared, so T: Sync
// is not required.
unsafe impl<T: Send, const N: usize> Sync for Shared<T, N> {}
// SAFETY: as above; ownership of queued T values moves with the buffer.
unsafe impl<T: Send, const N: usize> Send for Shared<T, N> {}

impl<T, const N: usize> Shared<T, N> {
    const MASK: usize = N - 1;
    const VALID: () = assert!(
        N.is_power_of_two() && N <= usize::MAX / 2,
        "ring capacity N must be a power of two"
    );
}

impl<T, const N: usize> Drop for Shared<T, N> {
    fn drop(&mut self) {
        // Both handles are gone, so we have exclusive access.
        let head = *self.head.0.get_mut();
        let mut tail = *self.tail.0.get_mut();
        while tail != head {
            // SAFETY: slots in [tail, head) were written by the producer and
            // not yet consumed, so they hold initialised values.
            unsafe { self.slots[tail & Self::MASK].get_mut().assume_init_drop() };
            tail = tail.wrapping_add(1);
        }
    }
}

/// Writing half of the ring. Owned by exactly one thread at a time.
pub struct Producer<T, const N: usize> {
    shared: Arc<Shared<T, N>>,
    head: usize,
    cached_tail: usize,
}

/// Reading half of the ring. Owned by exactly one thread at a time.
pub struct Consumer<T, const N: usize> {
    shared: Arc<Shared<T, N>>,
    tail: usize,
    cached_head: usize,
}

/// Creates a ring with capacity `N` (a power of two) and returns its two ends.
///
/// A non-power-of-two `N` is rejected at compile time.
pub fn channel<T: Send, const N: usize>() -> (Producer<T, N>, Consumer<T, N>) {
    #[allow(clippy::let_unit_value)]
    let () = Shared::<T, N>::VALID;
    let slots = (0..N)
        .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let shared = Arc::new(Shared {
        head: CachePadded(AtomicUsize::new(0)),
        tail: CachePadded(AtomicUsize::new(0)),
        slots,
    });
    (
        Producer {
            shared: Arc::clone(&shared),
            head: 0,
            cached_tail: 0,
        },
        Consumer {
            shared,
            tail: 0,
            cached_head: 0,
        },
    )
}

impl<T, const N: usize> Producer<T, N> {
    /// Enqueues `value`, or hands it back if the ring is full. Never blocks.
    #[inline]
    pub fn push(&mut self, value: T) -> Result<(), T> {
        let head = self.head;
        if head.wrapping_sub(self.cached_tail) == N {
            self.cached_tail = self.shared.tail.0.load(Ordering::Acquire);
            if head.wrapping_sub(self.cached_tail) == N {
                return Err(value);
            }
        }
        let slot = &self.shared.slots[head & Shared::<T, N>::MASK];
        // SAFETY: occupancy < N, so this slot is not in [tail, head); the
        // consumer finished reading it before publishing the tail we acquired.
        unsafe { (*slot.get()).write(value) };
        self.head = head.wrapping_add(1);
        self.shared.head.0.store(self.head, Ordering::Release);
        Ok(())
    }

    /// Number of free slots as last observed (a lower bound).
    pub fn free_slots(&self) -> usize {
        N - self
            .head
            .wrapping_sub(self.shared.tail.0.load(Ordering::Acquire))
    }

    /// Ring capacity.
    pub const fn capacity(&self) -> usize {
        N
    }
}

impl<T, const N: usize> Consumer<T, N> {
    /// Dequeues the oldest value, or `None` if the ring is empty. Never blocks.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        let tail = self.tail;
        if tail == self.cached_head {
            self.cached_head = self.shared.head.0.load(Ordering::Acquire);
            if tail == self.cached_head {
                return None;
            }
        }
        let slot = &self.shared.slots[tail & Shared::<T, N>::MASK];
        // SAFETY: tail < head (acquired), so the producer initialised this
        // slot and released it before publishing head.
        let value = unsafe { (*slot.get()).assume_init_read() };
        self.tail = tail.wrapping_add(1);
        self.shared.tail.0.store(self.tail, Ordering::Release);
        Some(value)
    }

    /// Number of queued values as last observed (a lower bound).
    pub fn len(&self) -> usize {
        self.shared
            .head
            .0
            .load(Ordering::Acquire)
            .wrapping_sub(self.tail)
    }

    /// True if no value was observed in the ring.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T, const N: usize> fmt::Debug for Producer<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Producer")
            .field("capacity", &N)
            .field("head", &self.head)
            .finish()
    }
}

impl<T, const N: usize> fmt::Debug for Consumer<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Consumer")
            .field("capacity", &N)
            .field("tail", &self.tail)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn fifo_order_and_exact_capacity() {
        let (mut p, mut c) = channel::<u32, 4>();
        assert_eq!(c.pop(), None);
        for i in 0..4 {
            p.push(i).unwrap();
        }
        assert_eq!(
            p.push(99),
            Err(99),
            "all N slots are usable, the N+1th is refused"
        );
        for i in 0..4 {
            assert_eq!(c.pop(), Some(i));
        }
        assert_eq!(c.pop(), None);
    }

    #[test]
    fn wraps_many_times() {
        let (mut p, mut c) = channel::<u64, 8>();
        let mut next_out = 0u64;
        for i in 0..10_000u64 {
            p.push(i).unwrap();
            if i % 3 == 0 {
                while let Some(v) = c.pop() {
                    assert_eq!(v, next_out);
                    next_out += 1;
                }
            }
        }
        while let Some(v) = c.pop() {
            assert_eq!(v, next_out);
            next_out += 1;
        }
        assert_eq!(next_out, 10_000);
    }

    #[test]
    fn capacity_one() {
        let (mut p, mut c) = channel::<i8, 1>();
        p.push(1).unwrap();
        assert_eq!(p.push(2), Err(2));
        assert_eq!(c.pop(), Some(1));
        p.push(3).unwrap();
        assert_eq!(c.pop(), Some(3));
    }

    struct Counted(Arc<AtomicUsize>);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn unconsumed_values_are_dropped_exactly_once() {
        let drops = Arc::new(AtomicUsize::new(0));
        {
            let (mut p, mut c) = channel::<Counted, 8>();
            for _ in 0..6 {
                assert!(p.push(Counted(Arc::clone(&drops))).is_ok());
            }
            drop(c.pop()); // 1 dropped here
            drop(c.pop()); // 2
            drop(p);
            assert_eq!(drops.load(Ordering::SeqCst), 2);
        } // consumer and shared dropped: 4 queued values
        assert_eq!(drops.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn cross_thread_sequence_is_lossless_and_ordered() {
        const ITEMS: u64 = if cfg!(miri) { 2_000 } else { 2_000_000 };
        let (mut p, mut c) = channel::<u64, 64>();
        let producer = std::thread::spawn(move || {
            for i in 0..ITEMS {
                let mut v = i;
                loop {
                    match p.push(v) {
                        Ok(()) => break,
                        Err(back) => {
                            v = back;
                            std::hint::spin_loop();
                        }
                    }
                }
            }
        });
        let mut expected = 0u64;
        while expected < ITEMS {
            match c.pop() {
                Some(v) => {
                    assert_eq!(v, expected);
                    expected += 1;
                }
                None => std::hint::spin_loop(),
            }
        }
        producer.join().unwrap();
        assert_eq!(c.pop(), None);
    }

    #[test]
    fn padding_separates_cursors() {
        let line = core::mem::align_of::<CachePadded<AtomicUsize>>();
        assert!(line >= 64);
        assert!(core::mem::size_of::<CachePadded<AtomicUsize>>() >= line);
    }
}
